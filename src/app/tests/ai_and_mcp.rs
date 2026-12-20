use super::*;
use crate::state::AiToolCall;
use serde_json::{Value, json};

#[test]
fn an_image_attachment_is_encoded_from_the_workspace() {
    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("shot.png"), b"\x89PNG\r\n\x1a\n").expect("image");
    let mut prompt = crate::input::PromptState::new(crate::input::PromptKind::AiAttachImage);
    prompt.fields[0] = "shot.png".to_string();
    app.submit_ai_attach_image(prompt);
    let image = app
        .state
        .ai
        .attachments
        .first()
        .and_then(|attachment| attachment.image.as_ref())
        .expect("image attachment");
    assert_eq!(image.mime, "image/png");
    assert_eq!(image.data, "iVBORw0KGgo=");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("attached image"))
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_todo_tool_updates_the_pinned_list_and_clears_with_the_conversation() {
    let (mut app, dir) = fixture("x\n");
    let summary = app
        .apply_todo(&json!({
            "items": [
                {"text": "Inspect", "phase": "Inspect"},
                {"text": "Ship", "done": true}
            ]
        }))
        .expect("todo");
    assert_eq!(summary, "todo: 1/2 done");
    assert_eq!(app.state.ai.todo.total(), 2);
    assert!(app.state.ai.todo.items[1].done);
    assert!(app.apply_todo(&json!({})).is_err());
    app.clear_ai();
    assert!(app.state.ai.todo.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_image_question_reaches_the_conversation_as_parts() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.state.config.ai.api_key.clear();
    app.state.config.ai.api_key_env.clear();
    app.finish_ai_question(
        "look".to_string(),
        vec![crate::state::AiAttachment {
            path: "shot.png".to_string(),
            text: String::new(),
            image: Some(crate::state::AiImage {
                mime: "image/png".to_string(),
                data: "YWJj".to_string(),
            }),
        }],
    );
    let content = app
        .state
        .ai
        .conversation
        .last()
        .map(|message| message["content"].clone())
        .or_else(|| app.state.ai.queued_question.clone())
        .expect("user content");
    assert_eq!(content[0]["text"], "look");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert_eq!(content[1]["data"], "YWJj");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_text_only_model_keeps_the_image_attachment() {
    let (mut app, dir) = fixture("x\n");
    let model = app.state.config.ai.model.clone();
    app.state.config.ai.model_configs.insert(
        model,
        crate::config::ModelConfig {
            input: vec!["text".to_string()],
            ..Default::default()
        },
    );
    app.state.ai.attachments.push(crate::state::AiAttachment {
        path: "shot.png".to_string(),
        text: String::new(),
        image: Some(crate::state::AiImage {
            mime: "image/png".to_string(),
            data: "YWJj".to_string(),
        }),
    });
    app.state.ai.input = "what is this?".to_string();
    app.submit_panel_input();
    assert!(app.ai_task.is_none());
    assert_eq!(
        app.state.ai.attachments.len(),
        1,
        "a refused attachment stays pending"
    );
    assert!(
        app.state.ui.message.contains("accepts no image input"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_provider_picker_selects_and_persists_a_provider() {
    let (mut app, dir) = fixture("x\n");
    {
        let ai = &mut app.state.config.ai;
        ai.providers.insert(
            "alpha".to_string(),
            crate::config::ProviderConfig {
                base_url: "https://alpha.test/v1".to_string(),
                model: "alpha-model".to_string(),
                ..Default::default()
            },
        );
        ai.providers.insert(
            "beta".to_string(),
            crate::config::ProviderConfig {
                base_url: "https://beta.test/v1".to_string(),
                model: "beta-model".to_string(),
                ..Default::default()
            },
        );
        assert!(ai.activate("alpha"));
    }
    assert_eq!(app.state.config.ai.model, "alpha-model");
    app.state.config_path = Some(dir.join("config.toml"));

    app.dispatch(Command::SelectAiProvider)
        .expect("open picker");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("provider prompt missing")
    };
    assert_eq!(
        prompt.candidates,
        vec!["alpha".to_string(), "beta".to_string()],
        "the picker lists the registry"
    );
    prompt.selected = 1;
    app.submit_prompt().expect("select provider");
    assert_eq!(app.state.config.ai.active_provider, "beta");
    assert_eq!(app.state.config.ai.base_url, "https://beta.test/v1");
    assert_eq!(app.state.config.ai.model, "beta-model");
    assert!(
        app.state.ui.message.contains("beta-model"),
        "{}",
        app.state.ui.message
    );
    let saved = std::fs::read_to_string(dir.join("config.toml")).expect("config file");
    assert!(
        saved.contains("active_provider = \"beta\""),
        "switch must be persisted: {saved}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_provider_picker_without_a_registry_reports_it() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::SelectAiProvider)
        .expect("no registry");
    assert!(
        app.state.ui.message.contains("ai.providers"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_model_picker_lists_each_providers_models_and_switches_provider() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        "[ai]\nactive_provider = \"alpha\"\n\n\
         [ai.providers.alpha]\nbase_url = \"https://alpha.test/v1\"\n\
         model = \"a-1\"\nmodels = [\"a-1\", \"a-2\"]\n\n\
         [ai.providers.beta]\nbase_url = \"https://beta.test/v1\"\n\
         model = \"b-1\"\nmodels = [\"b-1\", \"b-2\"]\n",
    )
    .expect("write");
    app.state.config_path = Some(path.clone());
    app.reload_config();

    app.dispatch(Command::AiSetModel).expect("model picker");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("model picker missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::AiModel);
    assert_eq!(
        prompt
            .model_providers
            .iter()
            .map(|provider| provider.name.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"],
        "providers fill the left column"
    );
    assert_eq!(
        prompt.provider_selected, 0,
        "the active provider is current"
    );
    assert_eq!(prompt.candidates, vec!["a-1", "a-2"]);
    assert_eq!(prompt.selected_candidate(), Some("a-1"));

    prompt.move_model_provider(1);
    assert_eq!(prompt.provider_selected, 1);
    assert_eq!(prompt.candidates, vec!["b-1", "b-2"]);
    assert_eq!(prompt.selected_candidate(), Some("b-1"));
    prompt.move_selection(1);
    app.submit_prompt().expect("select model");

    assert_eq!(app.state.config.ai.active_provider, "beta");
    assert_eq!(app.state.config.ai.model, "b-2");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(toml["ai"]["active_provider"].as_str(), Some("beta"));
    assert_eq!(
        toml["ai"]["providers"]["beta"]["model"].as_str(),
        Some("b-2"),
        "the chosen model is saved in its provider block"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_model_picker_falls_back_to_the_top_level_settings() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    std::fs::write(&path, "[ai]\nmodel = \"old\"\n").expect("write");
    app.state.config_path = Some(path.clone());

    app.dispatch(Command::AiSetModel).expect("model picker");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("model picker missing")
    };
    assert_eq!(prompt.model_providers.len(), 1);
    assert!(
        prompt.model_providers[0].name.is_empty(),
        "the top-level settings show as the default row"
    );
    assert_eq!(prompt.selected_candidate(), Some("openai/gpt-4o-mini"));
    prompt.fields[0] = "typed-model".to_string();
    prompt.refilter();
    app.submit_prompt().expect("set model");

    assert_eq!(app.state.config.ai.model, "typed-model");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(toml["ai"]["model"].as_str(), Some("typed-model"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tab_inserts_spaces_up_to_the_next_stop() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.editor.tab_size = 4;
    app.dispatch(Command::InsertTab).expect("tab");
    assert_eq!(text(&app), "    x\n");
    assert_eq!(cursor(&app), 4);

    let (mut app, dir_two) = fixture("x\n");
    app.state.config.editor.tab_size = 4;
    app.dispatch(Command::InsertText("abc".to_string()))
        .expect("type");
    press(&mut app, ratatui::crossterm::event::KeyCode::Tab);
    assert_eq!(
        text(&app),
        "abc x\n",
        "one space reaches the stop at column 4"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&dir_two).ok();
}

#[test]
fn tab_is_literal_when_insert_spaces_is_off() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.editor.insert_spaces = false;
    app.apply_document_indents();
    app.dispatch(Command::InsertTab).expect("tab");
    assert_eq!(text(&app), "\tx\n");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn save_as_existing_path_asks_before_overwriting() {
    let (mut app, dir) = fixture("one\n");
    let other = dir.join("other.txt");
    std::fs::write(&other, "keep\n").expect("seed");

    app.dispatch(Command::SavePrompt).expect("save as");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("save-as prompt missing")
    };
    prompt.fields[0] = other.to_string_lossy().into_owned();
    app.submit_prompt().expect("submit");

    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("overwrite confirmation missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::Overwrite);
    assert_eq!(prompt.target.as_deref(), Some(other.as_path()));
    assert_eq!(std::fs::read_to_string(&other).expect("read"), "keep\n");

    press(&mut app, ratatui::crossterm::event::KeyCode::Enter);
    assert!(!app.state.mode.is_prompt());
    assert_eq!(std::fs::read_to_string(&other).expect("read"), "one\n");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn save_as_new_path_writes_without_confirmation() {
    let (mut app, dir) = fixture("one\n");
    let new = dir.join("new.txt");

    app.dispatch(Command::SavePrompt).expect("save as");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("save-as prompt missing")
    };
    prompt.fields[0] = new.to_string_lossy().into_owned();
    app.submit_prompt().expect("submit");

    assert!(!app.state.mode.is_prompt());
    assert_eq!(std::fs::read_to_string(&new).expect("read"), "one\n");
    assert_eq!(
        app.state
            .active_document()
            .and_then(|document| document.path.clone()),
        Some(new)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn config_visibility_is_applied_at_startup() {
    use crate::terminal::Setup;
    use ratatui::Terminal;
    use ratatui::backend::CrosstermBackend;
    use ratatui::layout::Rect;

    let backend = CrosstermBackend::new(std::io::stdout());
    let terminal = Terminal::with_options(
        backend,
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 80, 24)),
        },
    )
    .expect("terminal");

    let mut config = AppConfig::default();
    config.explorer.visible = false;
    let dir = std::env::temp_dir().join(format!("i3-config-vis-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let app = App::new(
        Setup {
            terminal,
            keyboard_enhancement: false,
        },
        config,
        Vec::new(),
        vec![crate::app::OpenTarget {
            path: dir.clone(),
            line: None,
        }],
    )
    .expect("app");
    assert!(!app.state.explorer.visible);
    assert!(
        app.state
            .ui
            .message
            .contains("keyboard enhancement unavailable"),
        "{}",
        app.state.ui.message
    );
    assert!(
        !app.state
            .keymap
            .global
            .values()
            .any(|command| matches!(command, Command::SwitchWorkspace(0))),
        "ctrl+1 must be dropped without enhancement"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn startup_focuses_the_explorer_for_panel_selection() {
    use crate::terminal::Setup;
    use ratatui::Terminal;
    use ratatui::backend::CrosstermBackend;
    use ratatui::layout::Rect;

    let dir = std::env::temp_dir().join(format!("i3-startup-nav-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 80, 24)),
        },
    )
    .expect("terminal");
    let app = App::new(
        Setup {
            terminal,
            keyboard_enhancement: false,
        },
        AppConfig::default(),
        Vec::new(),
        vec![crate::app::OpenTarget {
            path: dir.clone(),
            line: None,
        }],
    )
    .expect("app");
    assert!(app.state.explorer.visible);
    assert_eq!(app.state.focus, Focus::Explorer);
    assert_eq!(app.state.focus_mode, FocusMode::Select);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_file_argument_starts_in_the_editor() {
    use crate::terminal::Setup;
    use ratatui::Terminal;
    use ratatui::backend::CrosstermBackend;
    use ratatui::layout::Rect;

    let dir = std::env::temp_dir().join(format!("i3-startup-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("file");
    let terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 80, 24)),
        },
    )
    .expect("terminal");
    let app = App::new(
        Setup {
            terminal,
            keyboard_enhancement: false,
        },
        AppConfig::default(),
        Vec::new(),
        vec![crate::app::OpenTarget {
            path: file.clone(),
            line: None,
        }],
    )
    .expect("app");
    assert!(matches!(app.state.focus, Focus::Pane(_)));
    assert_eq!(app.state.focus_mode, FocusMode::Entered);
    assert_eq!(
        app.state.active_document().and_then(|doc| doc.path.clone()),
        Some(file)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn palette_workspace_cycling_wraps() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::NewWorkspace).expect("new workspace");
    assert_eq!(app.state.workspaces.active, 1);
    app.dispatch(Command::NextWorkspace).expect("next");
    assert_eq!(app.state.workspaces.active, 0);
    app.dispatch(Command::PrevWorkspace).expect("previous");
    assert_eq!(app.state.workspaces.active, 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn messages_lists_every_startup_warning() {
    let (mut app, dir) = fixture("x\n");
    app.state.warnings = vec!["first warning".to_string(), "second warning".to_string()];
    app.dispatch(Command::Messages).expect("messages");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("messages prompt missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::Messages);
    assert_eq!(prompt.candidates, app.state.warnings);
    app.submit_prompt().expect("close");
    assert!(!app.state.mode.is_prompt());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn startup_message_points_at_the_remaining_warnings() {
    assert_eq!(crate::app::startup_message(&[]), "");
    assert_eq!(crate::app::startup_message(&["only".to_string()]), "only");
    assert_eq!(
        crate::app::startup_message(&["first".to_string(), "second".to_string()]),
        "first (+1 more; palette: messages)"
    );
}

#[test]
fn palette_lists_and_switches_workspaces() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::NewWorkspace).expect("new workspace");
    assert_eq!(app.state.workspaces.active, 1);

    app.dispatch(Command::Palette).expect("palette");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("palette prompt missing")
    };
    assert!(
        prompt
            .candidates
            .iter()
            .any(|name| name == "select_workspace")
    );
    assert!(
        !prompt
            .candidates
            .iter()
            .any(|name| name.starts_with("switch_workspace_"))
    );
    app.dispatch(Command::SelectWorkspace)
        .expect("workspace prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("workspace prompt missing")
    };
    let first = prompt
        .candidates
        .iter()
        .find(|candidate| candidate.starts_with("1  "))
        .cloned()
        .expect("first workspace");
    prompt.select_candidate(&first);
    app.submit_prompt().expect("switch");
    assert_eq!(app.state.workspaces.active, 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_commands_open_and_toggle_the_panel() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai_chat");
    assert!(app.state.ai.visible);
    assert!(app.state.ai.focused);
    assert!(!app.state.ai.entries.is_empty());

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.state.ai.focused);

    app.dispatch(Command::AiPanel).expect("ai_panel");
    assert!(!app.state.ai.visible);
    app.dispatch(Command::AiPanel).expect("ai_panel");
    assert!(app.state.ai.visible);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn embeddings_come_back_in_input_order() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    if std::process::Command::new("curl")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping embeddings: curl unavailable");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut request = [0u8; 8192];
        let _ = stream.read(&mut request);
        // Deliberately reversed: the transport must sort by `index`.
        let body = r#"{"data":[{"index":1,"embedding":[0,1]},{"index":0,"embedding":[1,0]}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let mut config = crate::ai::test_config(format!("http://{address}/v1"));
    config.api_key = "test-key".to_string();
    let vectors =
        crate::ai::embed(&config, "mock-embed", &["a".into(), "b".into()]).expect("embeddings");
    assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
}

fn code_call(id: &str, code: &str) -> AiToolCall {
    AiToolCall {
        id: id.to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "code".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"code": code}),
    }
}

fn settle_code(app: &mut crate::app::App) {
    for _ in 0..20_000 {
        app.pump_code();
        if app.code_task.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("code task did not finish");
}

/// A sandbox MCP call only finishes when the MCP pump runs too.
fn settle_code_mcp(app: &mut crate::app::App) {
    for _ in 0..20_000 {
        app.pump_code();
        app.pump_mcp();
        if app.code_task.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("code task did not finish");
}

fn start_code(app: &mut crate::app::App, id: &str, code: &str) {
    app.state.ai.pending.push_back(code_call(id, code));
    app.allow_ai_tool();
    settle_code(app);
}

fn last_tool_result(app: &crate::app::App) -> (String, bool) {
    let message = app.state.ai.conversation.last().expect("tool result");
    assert_eq!(message["role"], "tool", "{message}");
    (
        message["content"].as_str().unwrap_or_default().to_string(),
        message["is_error"] == true,
    )
}

fn run_code(app: &mut crate::app::App, code: &str) -> Result<String, String> {
    start_code(app, "code", code);
    let (text, error) = last_tool_result(app);
    if error { Err(text) } else { Ok(text) }
}

#[test]
fn the_code_tool_is_offered_and_composes_tools() {
    let (mut app, dir) = fixture("needle\n");
    let tools = app.ai_tool_definitions();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "native__code"),
        "{tools:?}"
    );
    assert_eq!(crate::native::capability("code"), "read-only");
    let output = run_code(
        &mut app,
        "local hits = tools.search({query = 'needle'})\nreturn hits",
    )
    .expect("code runs");
    assert!(output.contains("needle"), "{output}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_pauses_for_an_unapproved_write() {
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    assert!(app.ai_turn_active(), "a pause must block new work");
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("write is pending");
    assert_eq!(paused.tool, "write_file");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("Allow native/write_file")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(!dir.join("new.txt").exists());

    app.approve_code_pause(None);
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("written file"),
        "data\n"
    );
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("created new.txt"), "{text}");
    assert_eq!(app.native_undo.len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_deny_finishes_with_an_error() {
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    app.deny_code_pause();
    assert!(app.state.ai.code_run.is_none());
    assert!(!dir.join("new.txt").exists());
    let (text, error) = last_tool_result(&app);
    assert!(error, "{text}");
    assert!(text.contains("denied by user"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_cancel_finishes_a_pause() {
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    app.cancel_ai_turn();
    assert!(app.state.ai.code_run.is_none());
    assert!(!dir.join("new.txt").exists());
    let (text, _) = last_tool_result(&app);
    assert!(text.contains("cancelled"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_grant_applies_to_the_pause() {
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    app.approve_code_pause(Some((false, false)));
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("written file"),
        "data\n"
    );
    let root = std::fs::canonicalize(&dir).expect("root");
    assert!(
        app.state
            .ai
            .session_grants
            .contains(&crate::ai::approval::folder_grant_key(
                crate::native::SERVER,
                "write_file",
                &root.display().to_string()
            )),
        "{:?}",
        app.state.ai.session_grants
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn approving_inside_the_project_covers_other_project_paths() {
    use crate::ai::approval::Decision;
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    app.approve_code_pause(Some((false, false)));
    settle_code(&mut app);
    let write = AiToolCall {
        id: "code".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "write_file".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({"path": "nested/other.txt", "content": "x"}),
    };
    assert_eq!(app.ai_approval_decision(&write), Decision::Auto);
    let outside = AiToolCall {
        arguments: serde_json::json!({"path": "../outside.txt", "content": "x"}),
        ..write
    };
    assert_eq!(app.ai_approval_decision(&outside), Decision::Prompt);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_writes_after_a_grant() {
    let (mut app, dir) = fixture("needle\n");
    let target = app
        .ai_call_target(&serde_json::json!({"path": "new.txt"}))
        .expect("target");
    app.state
        .ai
        .session_grants
        .insert(crate::ai::approval::grant_key(
            crate::native::SERVER,
            "write_file",
            Some(target.as_str()),
        ));
    let output = run_code(
        &mut app,
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    )
    .expect("write runs");
    assert!(output.contains("created new.txt"), "{output}");
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("written file"),
        "data\n"
    );
    assert_eq!(app.native_undo.len(), 1);
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("[write] write_file new.txt")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("diff -- new.txt")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_blocks_writes_in_plan_mode() {
    let (mut app, dir) = fixture("needle\n");
    let target = app
        .ai_call_target(&serde_json::json!({"path": "new.txt"}))
        .expect("target");
    app.state
        .ai
        .session_grants
        .insert(crate::ai::approval::grant_key(
            crate::native::SERVER,
            "write_file",
            Some(target.as_str()),
        ));
    app.state.ai.plan_mode = true;
    let error = run_code(
        &mut app,
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    )
    .expect_err("plan mode blocks the write");
    assert!(error.contains("plan mode"), "{error}");
    assert!(!dir.join("new.txt").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_rejects_a_dirty_buffer() {
    let (mut app, dir) = fixture("needle\n");
    for document in app.state.documents.values_mut() {
        document.dirty = true;
    }
    let error = run_code(&mut app, "return tools.read_file({path = 'note.txt'})")
        .expect_err("dirty buffer is rejected");
    assert!(error.contains("unsaved changes"), "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_native_search_tool_needs_no_path_argument() {
    let (mut app, dir) = fixture("needle in the haystack\n");
    let call = crate::state::AiToolCall {
        id: "c1".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "search".to_string(),
        capability: "read".to_string(),
        arguments: serde_json::json!({"query": "needle"}),
    };
    let root = app.state.explorer.root.clone();
    let output = app.run_native_tool(&root, &call).expect("search runs");
    assert!(output.contains("needle"), "{output}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_saved_conversation_with_a_dangling_tool_call_is_repaired() {
    let mut conversation = vec![
        serde_json::json!({"role": "user", "content": "hi"}),
        serde_json::json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "x", "arguments": "{}"}}
        ]}),
        serde_json::json!({"role": "tool", "tool_call_id": "c1", "content": "ok"}),
        serde_json::json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "c2", "type": "function", "function": {"name": "y", "arguments": "{}"}}
        ]}),
    ];
    crate::app::App::repair_dangling_tool_calls(&mut conversation);
    let last = conversation.last().expect("tool message");
    assert_eq!(last["role"], "tool");
    assert_eq!(last["tool_call_id"], "c2");
    assert_eq!(
        conversation
            .iter()
            .filter(|message| message["tool_call_id"] == "c1")
            .count(),
        1,
        "an answered call is not closed twice"
    );
}

#[test]
fn the_subscription_picker_releases_servers_with_spaces_in_their_name() {
    let (mut app, dir) = fixture("x\n");
    app.mcp_subscriptions
        .insert(("my server".to_string(), "mock://docs".to_string()));
    let mut prompt =
        crate::input::prompt::PromptState::new(crate::input::PromptKind::McpSubscriptions);
    app.fill_subscription_candidates(&mut prompt);
    assert_eq!(prompt.candidates, vec!["my server mock://docs"]);
    app.unsubscribe_mcp_subscription(0);
    assert!(app.mcp_subscriptions.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_failed_mcp_tool_call_is_answered_in_the_conversation() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{"id": "c1", "type": "function",
                        "function": {"name": "mcp__srv__tool", "arguments": "{}"}}]
    })];
    app.state.ai.waiting = Some(crate::state::AiWaiting {
        id: "c1".to_string(),
        server: "srv".to_string(),
        tool: "tool".to_string(),
        capability: "read".to_string(),
    });
    app.state.ai.busy = true;
    app.handle_mcp_failure("srv", "request timed out".to_string());

    let last = app.state.ai.conversation.last().expect("tool message");
    assert_eq!(last["role"], "tool");
    assert_eq!(last["tool_call_id"], "c1");
    assert!(
        last["content"]
            .as_str()
            .is_some_and(|text| text.contains("timed out"))
    );
    assert!(!app.state.ai.busy, "the failed turn must stop waiting");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_mcp_notice_does_not_abort_the_running_call() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.waiting = Some(crate::state::AiWaiting {
        id: "c1".to_string(),
        server: "srv".to_string(),
        tool: "tool".to_string(),
        capability: "read".to_string(),
    });
    app.state.ai.queued_question = Some(json!("next question"));
    app.handle_mcp_notice("MCP srv: tool list changed; refresh tools".to_string());
    assert!(app.state.ai.waiting.is_some(), "a notice is not a failure");
    assert!(app.state.ai.queued_question.is_some());
    assert_eq!(
        app.state.ui.message, "MCP srv: tool list changed; refresh tools",
        "the user must be told the tool list changed"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_queued_question_is_resumed_when_a_server_failure_ends_tool_loading() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.queued_question = Some(json!("what now?"));
    app.handle_mcp_failure("srv", "server stopped".to_string());
    assert!(
        app.state.ai.queued_question.is_none(),
        "the question must not be stranded"
    );
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "what now?"),
        "{:?}",
        app.state.ai.conversation
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_failure_on_another_server_leaves_the_waiting_call_alone() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.waiting = Some(crate::state::AiWaiting {
        id: "c1".to_string(),
        server: "srv".to_string(),
        tool: "tool".to_string(),
        capability: "read".to_string(),
    });
    app.handle_mcp_failure("other", "server stopped".to_string());
    assert!(app.state.ai.waiting.is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_palette_adds_an_ai_provider_and_changes_its_model_and_key_env() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    std::fs::write(&path, "[ai]\nmodel = \"old\"\n").expect("write");
    app.state.config_path = Some(path.clone());

    app.dispatch(Command::AiAddProvider)
        .expect("provider prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("add-provider prompt missing")
    };
    assert_eq!(
        prompt.fields.len(),
        5,
        "name, url, model, key env, optional key"
    );
    prompt.fields[0] = "local".to_string();
    prompt.fields[1] = "http://127.0.0.1:9/v1".to_string();
    prompt.fields[2] = "qwen".to_string();
    prompt.fields[3] = "OLLAMA_KEY".to_string();
    app.submit_prompt().expect("add provider");

    assert_eq!(app.state.config.ai.active_provider, "local");
    assert_eq!(app.state.config.ai.model, "qwen");
    assert_eq!(app.state.config.ai.api_key_env, "OLLAMA_KEY");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(toml["ai"]["active_provider"].as_str(), Some("local"));
    assert_eq!(
        toml["ai"]["providers"]["local"]["base_url"].as_str(),
        Some("http://127.0.0.1:9/v1")
    );

    app.dispatch(Command::AiSetModel).expect("model prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("model prompt missing")
    };
    assert_eq!(
        prompt.selected_candidate(),
        Some("qwen"),
        "the provider's current model is preselected"
    );
    prompt.fields[0] = "qwen2.5-coder".to_string();
    prompt.refilter();
    app.submit_prompt().expect("set model");
    assert_eq!(app.state.config.ai.model, "qwen2.5-coder");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(
        toml["ai"]["providers"]["local"]["model"].as_str(),
        Some("qwen2.5-coder")
    );
    assert_eq!(toml["ai"]["model"].as_str(), Some("old"));

    app.dispatch(Command::AiSetKey).expect("key prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("key prompt missing")
    };
    prompt.fields[0] = "LOCAL_KEY".to_string();
    app.submit_prompt().expect("set key");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(
        toml["ai"]["providers"]["local"]["api_key_env"].as_str(),
        Some("LOCAL_KEY")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_provider_can_store_an_api_key_instead_of_an_environment_variable() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    std::fs::write(&path, "[ai]\n").expect("write");
    app.state.config_path = Some(path.clone());

    app.dispatch(Command::AiAddProvider).expect("prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("add-provider prompt missing")
    };
    prompt.fields[0] = "direct".to_string();
    prompt.fields[1] = "https://api.example/v1".to_string();
    prompt.fields[2] = "model-a".to_string();
    prompt.fields[3] = String::new();
    prompt.fields[4] = "sk-test-123".to_string();
    app.submit_prompt().expect("add provider");

    assert_eq!(app.state.config.ai.api_key, "sk-test-123");
    assert_eq!(app.state.config.ai.api_key_env, "");
    let text = std::fs::read_to_string(&path).expect("read");
    let toml: toml::Value = toml::from_str(&text).expect("valid toml");
    assert_eq!(
        toml["ai"]["providers"]["direct"]["api_key"].as_str(),
        Some("sk-test-123")
    );
    assert!(
        app.state.ui.message.contains("plaintext"),
        "{}",
        app.state.ui.message
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the config keeps the key owner-only");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_invalid_provider_name_is_refused_without_writing() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    std::fs::write(&path, "[ai]\n").expect("write");
    let before = std::fs::read_to_string(&path).expect("read");
    app.state.config_path = Some(path.clone());
    app.dispatch(Command::AiAddProvider).expect("prompt");
    if let InputMode::Prompt(prompt) = &mut app.state.mode {
        prompt.fields[0] = "my provider".to_string();
        prompt.fields[1] = "http://127.0.0.1:9/v1".to_string();
        prompt.fields[2] = "model".to_string();
    }
    app.submit_prompt().expect("submit");
    assert!(
        app.state.ui.message.contains("letters, digits"),
        "{}",
        app.state.ui.message
    );
    assert_eq!(std::fs::read_to_string(&path).expect("read"), before);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_wheel_scrolls_the_ai_transcript_without_taking_focus() {
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("panel");
    app.state.ai.entries = (0..200).map(|index| format!("line {index}")).collect();
    crate::ui::compute_layout(&mut app.state, Rect::new(0, 0, 100, 40));
    let area = app.state.ui.ai;
    let before = app.state.focus;
    let column = area.x + 2;
    let row = area.y + 2;

    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column,
        row,
        modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
    });
    assert!(app.state.ai.scroll > 0, "the transcript must scroll");
    assert!(!app.state.ai.follow, "a manual scroll stops following");
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column,
        row,
        modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
    });
    assert_eq!(app.state.ai.scroll, 0);
    assert_eq!(app.state.focus, before, "the wheel must not take focus");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_transcript_follows_output_until_the_user_scrolls() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("panel");
    app.state.ai.entries = (0..200).map(|index| format!("line {index}")).collect();
    crate::ui::compute_layout(&mut app.state, Rect::new(0, 0, 100, 40));

    app.pump_ai();
    let bottom = crate::ui::ai::max_scroll(&app.state);
    assert_eq!(app.state.ai.scroll, bottom, "the newest line is visible");
    assert!(bottom > 0);

    app.state.ai.focused = true;
    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert!(!app.state.ai.follow);
    let paused = app.state.ai.scroll;

    app.state.ai.entries.push("more output".to_string());
    app.pump_ai();
    assert_eq!(
        app.state.ai.scroll, paused,
        "following stays off until the user asks for it"
    );

    app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    assert!(app.state.ai.follow);
    let latest = crate::ui::ai::max_scroll(&app.state);
    assert_eq!(app.state.ai.scroll, latest);
    app.state.ai.entries.push("even newer".to_string());
    app.pump_ai();
    assert_eq!(app.state.ai.scroll, crate::ui::ai::max_scroll(&app.state));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_rules_overlay_takes_keys_before_the_ai_panel_under_it() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.focused = true;
    app.dispatch(Command::AiRules).expect("rules");
    assert!(app.state.rules_view.is_some(), "overlay is open");
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(
        app.state.rules_view.is_none(),
        "Escape must close the overlay on screen, not the panel behind it"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn blocked_calls_and_model_requests_reach_the_log_file() {
    let (app, dir) = fixture("x\n");
    let log = dir.join("log.jsonl");
    let _log = crate::logging::use_path_for_test(Some(log.clone()));

    crate::app::audit::blocked(
        &app.state,
        "call-9",
        "native",
        "write_file",
        &serde_json::json!({"path": "new.txt"}),
        "tool policy",
    );
    crate::app::audit::model_request(
        &app.state,
        &crate::app::audit::ModelRequest {
            round: 2,
            model: "mock-model",
            original_messages: 4,
            sent_messages: 3,
            estimated_tokens: 120,
            latency: std::time::Duration::from_millis(7),
            stop: "tool_calls",
            prompt_tokens: Some(100),
            completion_tokens: Some(20),
            tool_calls: 1,
        },
    );

    let text = std::fs::read_to_string(&log).expect("log file");
    let events: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    assert!(
        events.iter().any(|event| {
            event["event"] == "tool_blocked"
                && event["tool"] == "write_file"
                && event["reason"] == "tool policy"
                && event.get("arguments").is_none()
        }),
        "arguments must stay out of the file: {events:?}"
    );
    assert!(
        events.iter().any(|event| {
            event["event"] == "model_request"
                && event["model"] == "mock-model"
                && event["round"] == 2
                && event["latency_ms"] == 7
        }),
        "{events:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn watcher_faults_are_logged() {
    let (mut app, dir) = fixture("x\n");
    let log = dir.join("log.jsonl");
    let _log = crate::logging::use_path_for_test(Some(log.clone()));

    let workspace = app.state.workspaces.active().id;
    let watcher = crate::watch::Watcher::empty().expect("watcher");
    watcher.inject_for_test(Ok(
        notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan)
    ));
    watcher.inject_for_test(Err(notify::Error::generic("boom")));
    app.watchers.push((workspace, watcher));

    app.pump_watcher();

    let text = std::fs::read_to_string(&log).expect("log file");
    assert!(text.contains("\"event\":\"watcher_rescan\""), "{text}");
    assert!(text.contains("\"event\":\"watcher_error\""), "{text}");
    assert!(text.contains("boom"), "{text}");
    assert!(
        app.state.ui.message.contains("overflow") && app.state.ui.message.contains("boom"),
        "the error must survive the rescan notice: {}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn semantic_index_and_status_report_the_built_index() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut request = [0u8; 16384];
        let _ = stream.read(&mut request);
        let body = r#"{"data":[{"index":0,"embedding":[1,0]}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    crate::semantic::use_path_for_test(Some(dir.join("semantic_index.json")));
    let _log = crate::logging::use_path_for_test(Some(dir.join("log.jsonl")));
    // A blank buffer has no chunks, and a dirty one is skipped: neither may
    // inflate the summary.
    let blank = dir.join("blank.txt");
    std::fs::write(&blank, "\n\n\n").expect("blank");
    let blank_id = app.state.ids.document();
    app.state.documents.insert(
        blank_id,
        crate::editor::document::Document::open(blank_id, blank).expect("open blank"),
    );
    app.state
        .documents
        .get_mut(&blank_id)
        .expect("blank")
        .insert(0, "x", 0, (0, 0));
    app.dispatch(Command::AiSemanticIndex).expect("index");
    assert!(
        app.semantic_index_task.is_some(),
        "the build must run in the background"
    );
    assert!(
        app.state.ui.message.contains("building in the background"),
        "{}",
        app.state.ui.message
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && app.semantic_index_task.is_some() {
        app.pump_semantic();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(app.semantic_index_task.is_none(), "build did not finish");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("dirty buffer(s) skipped")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state.ui.message.contains("from 1 file(s)"),
        "a skipped buffer must not be counted: {}",
        app.state.ui.message
    );
    app.dispatch(Command::AiSemanticStatus).expect("status");
    assert!(
        app.state.ui.message.contains("semantic index: 1 chunks"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unchanged_file_is_embedded_only_once() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    // Exactly one embedding request is served; a second one would be refused,
    // which is how the test proves the rebuild skipped the file.
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut request = [0u8; 16384];
        let _ = stream.read(&mut request);
        let body = r#"{"data":[{"index":0,"embedding":[1,0]}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    let index_path = dir.join("semantic_index.json");
    crate::semantic::use_path_for_test(Some(index_path.clone()));

    let build = |app: &mut App| {
        app.dispatch(Command::AiSemanticIndex).expect("build");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline && app.semantic_index_task.is_some() {
            app.pump_semantic();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.semantic_index_task.is_none(), "build did not finish");
    };
    build(&mut app);
    assert!(
        app.state.ui.message.contains("1 embedded"),
        "{}",
        app.state.ui.message
    );

    assert!(
        crate::semantic::Index::load(&index_path).is_some(),
        "the first build must have written the index"
    );
    build(&mut app);
    assert!(
        app.state.ui.message.contains("1 reused"),
        "{}",
        app.state.ui.message
    );
    assert!(
        !app.state.ui.message.contains("failed"),
        "the rebuild must not embed again: {}",
        app.state.ui.message
    );
    let index = crate::semantic::Index::load(&index_path).expect("index");
    assert_eq!(index.entries.len(), 1);
    assert_eq!(index.files.len(), 1);

    crate::semantic::use_path_for_test(None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn semantic_memory_attaches_the_closest_chunk() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        for body in [
            r#"{"data":[{"index":0,"embedding":[1,0]}]}"#,
            r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
        ] {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 16384];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    app.state.config.ai.semantic_memory = true;
    app.state.config.ai.semantic_top_k = 1;
    let index_path = dir.join("semantic_index.json");
    crate::semantic::use_path_for_test(Some(index_path.clone()));
    let mut index = crate::semantic::Index::empty("mock-embed");
    index.entries.push(crate::semantic::Entry {
        chunk: crate::semantic::Chunk {
            path: dir.join("note.txt"),
            start_line: 0,
            end_line: 1,
            text: "the needle".to_string(),
        },
        vector: vec![1.0, 0.0],
    });
    index.save(&index_path).expect("seed");

    app.dispatch(Command::AiChat).expect("panel");
    app.state.ai.input = "where is the needle".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_semantic();
        app.pump_ai();
        if app
            .state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("(semantic)"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("(semantic)")),
        "{:?}",
        app.state.ai.entries
    );

    crate::semantic::use_path_for_test(None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn semantic_query_embedding_does_not_block_the_editor() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        for (body, delay) in [
            (r#"{"data":[{"index":0,"embedding":[1,0]}]}"#, 300u64),
            (
                r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
                0u64,
            ),
        ] {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 16384];
            let _ = stream.read(&mut request);
            std::thread::sleep(Duration::from_millis(delay));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    app.state.config.ai.semantic_memory = true;
    app.state.config.ai.semantic_top_k = 1;
    let index_path = dir.join("semantic_index.json");
    crate::semantic::use_path_for_test(Some(index_path.clone()));
    let mut index = crate::semantic::Index::empty("mock-embed");
    index.entries.push(crate::semantic::Entry {
        chunk: crate::semantic::Chunk {
            path: dir.join("note.txt"),
            start_line: 0,
            end_line: 1,
            text: "the needle".to_string(),
        },
        vector: vec![1.0, 0.0],
    });
    index.save(&index_path).expect("seed");

    app.dispatch(Command::AiChat).expect("panel");
    app.state.ai.input = "where is the needle".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));

    assert!(
        app.semantic_task.is_some(),
        "the question must be deferred to the worker"
    );
    assert!(
        !app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["role"] == "user"),
        "the request must not start before the embedding arrives: {:?}",
        app.state.ai.conversation
    );

    // A second Enter while the worker runs must not start a competing request.
    app.state.ai.input = "second question".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert!(
        app.state
            .ui
            .message
            .contains("still preparing semantic context"),
        "{}",
        app.state.ui.message
    );
    assert!(
        app.semantic_task.is_some(),
        "the first question keeps its worker"
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_semantic();
        app.pump_ai();
        if app
            .state
            .ai
            .conversation
            .iter()
            .any(|message| message.to_string().contains("(semantic)"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| message.to_string().contains("(semantic)")),
        "{:?}",
        app.state.ai.conversation
    );
    assert!(app.semantic_task.is_none(), "the task must be consumed");

    crate::semantic::use_path_for_test(None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn embeddings_retry_a_transient_failure() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        for (status, body) in [
            ("500 Internal Server Error", ""),
            ("200 OK", r#"{"data":[{"index":0,"embedding":[1,0]}]}"#),
        ] {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let mut config = crate::ai::test_config(format!("http://{address}/v1"));
    config.api_key = "test-key".to_string();
    config.retry_attempts = 1;
    config.retry_base_ms = 10;
    let vectors =
        crate::ai::embed(&config, "mock-embed", &["x".to_string()]).expect("retry succeeds");
    assert_eq!(vectors, vec![vec![1.0, 0.0]]);
}

#[test]
fn a_failed_batch_keeps_the_index_built_so_far() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let data: Vec<serde_json::Value> = (0..16)
        .map(|index| serde_json::json!({"index": index, "embedding": [1.0, 0.0]}))
        .collect();
    let first_body = serde_json::json!({"data": data}).to_string();
    std::thread::spawn(move || {
        for (status, body) in [
            ("200 OK", first_body.as_str()),
            ("500 Internal Server Error", ""),
        ] {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 32768];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let text: String = (0..700).map(|line| format!("line {line}\n")).collect();
    let (mut app, dir) = fixture(&text);
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    app.state.config.ai.retry_attempts = 0;
    let index_path = dir.join("semantic_index.json");
    crate::semantic::use_path_for_test(Some(index_path.clone()));

    app.dispatch(Command::AiSemanticIndex).expect("index");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && app.semantic_index_task.is_some() {
        app.pump_semantic();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(app.semantic_index_task.is_none(), "build did not finish");
    assert!(
        app.state.ui.message.contains("2 chunk(s) failed"),
        "the failed batch must be reported: {}",
        app.state.ui.message
    );
    let index = crate::semantic::Index::load(&index_path).expect("index");
    assert_eq!(index.entries.len(), 16, "the successful batch is kept");

    crate::semantic::use_path_for_test(None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn oversized_chunks_are_reported() {
    let _guard = crate::semantic::lock_for_test();
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut request = [0u8; 8192];
        let _ = stream.read(&mut request);
        let body = r#"{"data":[{"index":0,"embedding":[1,0]}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });

    // 40 short lines fill the first chunk; the 600-char line is its own chunk and
    // cannot fit the 500-char budget, so it must be counted, not dropped silently.
    let mut text = String::new();
    for line in 0..40 {
        text.push_str(&format!("line {line}\n"));
    }
    text.push_str(&"x".repeat(600));
    text.push('\n');

    let (mut app, dir) = fixture(&text);
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.embedding_model = "mock-embed".to_string();
    app.state.config.ai.semantic_max_chars = 500;
    let index_path = dir.join("semantic_index.json");
    crate::semantic::use_path_for_test(Some(index_path.clone()));

    app.dispatch(Command::AiSemanticIndex).expect("index");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && app.semantic_index_task.is_some() {
        app.pump_semantic();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(app.semantic_index_task.is_none(), "build did not finish");
    assert!(
        app.state.ui.message.contains("1 chunk(s) too large"),
        "{}",
        app.state.ui.message
    );
    let index = crate::semantic::Index::load(&index_path).expect("index");
    assert_eq!(index.entries.len(), 1);

    crate::semantic::use_path_for_test(None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_live_request_is_not_replaced() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let connections = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&connections);
    std::thread::spawn(move || {
        listener.set_nonblocking(true).ok();
        let deadline = Instant::now() + Duration::from_millis(900);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    seen.fetch_add(1, Ordering::Relaxed);
                    let mut request = [0u8; 8192];
                    let _ = stream.read(&mut request);
                    // Hold the connection so the client task stays alive.
                    std::thread::sleep(Duration::from_millis(300));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.api_key = "test-key".to_string();
    app.state.config.ai.retry_attempts = 0;

    app.finish_ai_question("first".to_string(), Vec::new());
    assert!(app.ai_task.is_some(), "the first request must be live");
    app.finish_ai_question("second".to_string(), Vec::new());

    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        connections.load(Ordering::Relaxed),
        1,
        "a live request must not be replaced by a second one"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_subscription_picker_releases_one_entry() {
    let (mut app, dir) = fixture("x\n");
    app.mcp_subscriptions
        .insert(("mock".to_string(), "mock://readme".to_string()));
    app.mcp_subscriptions
        .insert(("mock".to_string(), "mock://notes".to_string()));

    app.dispatch(Command::McpUnsubscribe).expect("open picker");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("subscription prompt missing")
    };
    assert_eq!(prompt.candidates.len(), 2, "{:?}", prompt.candidates);
    prompt.selected = prompt
        .candidates
        .iter()
        .position(|candidate| candidate == "mock mock://notes")
        .expect("notes candidate");
    app.submit_prompt().expect("release one");

    assert_eq!(app.mcp_subscriptions.len(), 1);
    assert!(
        app.mcp_subscriptions
            .contains(&("mock".to_string(), "mock://readme".to_string()))
    );
    assert!(
        app.state.ui.message.contains("mock://notes"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_failed_verify_after_an_edit_reaches_the_next_request() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let responses = [
        r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"native__write_file","arguments":"{\"path\":\"new.txt\",\"content\":\"hi\\n\"}"}}]}}]}"#,
        r#"{"choices":[{"message":{"role":"assistant","content":"final answer"}}]}"#,
    ];
    std::thread::spawn(move || {
        for body in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 65536];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.state.config.ai.verify_after_edit = true;
    app.state.config.ai.verify_after_edit_command = "t".to_string();
    app.state.config.ai.verify.insert(
        "t".to_string(),
        crate::config::VerifyConfig {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "echo broken; exit 1".to_string()],
            timeout_secs: 5,
            sandbox: false,
        },
    );

    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "write the file".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.state.ai.pending.is_empty() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    let call = app
        .state
        .ai
        .pending
        .front()
        .cloned()
        .expect("pending write");
    assert_eq!(call.server, "native");
    assert_eq!(call.tool, "write_file");

    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let verify_output = |app: &App| {
        app.state.ai.conversation.iter().any(|message| {
            message
                .get("content")
                .and_then(|value| value.as_str())
                .is_some_and(|text| text.contains("broken"))
        })
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !verify_output(&app) {
        app.pump_native_verify();
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[verify] t after edit")),
        "the automatic pass never started: {:?}",
        app.state.ai.entries
    );
    assert!(
        verify_output(&app),
        "the failure did not reach the model: {:?}",
        app.state.ai.conversation
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("written file"),
        "hi\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_harness_confirms_a_tool_and_returns_the_final_answer() {
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping AI harness: python3 unavailable");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let responses = [
        r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"mock__echo","arguments":"{\"text\":\"hello\"}"}}]}}]}"#,
        r#"{"choices":[{"message":{"role":"assistant","content":"final answer"}}]}"#,
    ];
    std::thread::spawn(move || {
        for body in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    app.state.config.ai = crate::ai::test_config(format!("http://{address}/v1"));
    app.mcp
        .as_mut()
        .expect("mcp")
        .list_tools("mock")
        .expect("load tools");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if app
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty()),
        "mock MCP tools did not load"
    );

    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "use echo".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.state.ai.pending.is_empty() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    let call = app.state.ai.pending.front().cloned().expect("pending tool");
    assert_eq!(call.server, "mock");
    assert_eq!(call.tool, "echo");

    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline
        && !app
            .state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("final answer"))
    {
        app.pump_mcp();
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("final answer")),
        "{:?}",
        app.state.ai.entries
    );
    assert_eq!(text(&app), "x\n", "AI harness must not edit the buffer");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_waits_for_mcp_tools_before_the_first_request() {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping AI tool readiness: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    let hash = app
        .mcp
        .as_ref()
        .and_then(|mcp| mcp.config_hash("mock"))
        .expect("config hash");
    app.mcp_trusted.insert(hash);
    app.state.config.ai.base_url.clear();

    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "hello".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert!(app.ai_task.is_none(), "request must wait for tools");
    assert!(app.state.ai.queued_question.is_some());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("loading"))
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.state.ai.queued_question.is_some() {
        app.pump_mcp();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.state.ai.queued_question.is_none());
    assert!(
        app.state.ai.tool_map.contains_key("mock__echo"),
        "first request must carry the loaded MCP tools"
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.ai_task.is_some() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["role"] == "user" && message["content"] == "hello")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn cancelling_an_ai_tool_call_stops_the_mcp_server() {
    use crate::state::AiWaiting;
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping AI cancellation: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    app.mcp
        .as_mut()
        .expect("mcp")
        .list_tools("mock")
        .expect("load tools");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if app
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.mcp.as_ref().is_some_and(|mcp| mcp.is_running("mock")));

    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.waiting = Some(AiWaiting {
        id: "call-cancel".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "destructive".to_string(),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Esc,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert!(!app.mcp.as_ref().is_some_and(|mcp| mcp.is_running("mock")));
    assert!(app.state.ai.waiting.is_none());
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "Tool call cancelled.")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn native_ai_tools_read_and_edit_the_open_document() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.pending.push_back(AiToolCall {
        id: "native-read".to_string(),
        server: "native".to_string(),
        tool: "read_file".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "note.txt"}),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let tool_message = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message["content"].as_str())
        .expect("native read result");
    assert!(tool_message.contains("snapshot:"), "{tool_message}");
    assert!(tool_message.contains("1:"), "{tool_message}");
    app.pump_ai();

    let read = crate::native::read_file(
        &app.state.explorer.root,
        &serde_json::json!({"path": "note.txt"}),
    )
    .expect("read");
    let snapshot = read
        .lines()
        .find_map(|line| line.strip_prefix("snapshot: "))
        .expect("snapshot");
    let line = read.lines().find(|line| line.contains("|x")).expect("line");
    let (head, _) = line.split_once('|').expect("separator");
    let (number, hash) = head.split_once(':').expect("hash");
    app.state.ai.pending.push_back(AiToolCall {
        id: "native-edit".to_string(),
        server: "native".to_string(),
        tool: "edit_file".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({
            "path": "note.txt",
            "snapshot": snapshot,
            "edits": [{"line": number.parse::<usize>().unwrap(), "hash": hash, "text": "y"}]
        }),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("note.txt")).expect("edited file"),
        "y\n"
    );
    assert!(app.state.documents.values().any(|document| {
        document.rope().len_chars() == 2
            && document.rope().char(0) == 'y'
            && document.rope().char(1) == '\n'
    }));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn native_ai_write_file_creates_and_undoes_a_file() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.state.config.ai.stream = false;
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.pending.push_back(AiToolCall {
        id: "native-write".to_string(),
        server: "native".to_string(),
        tool: "write_file".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({"path": "new.txt", "content": "new\n"}),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("created file"),
        "new\n"
    );
    app.dispatch(Command::AiUndoEdit).expect("undo write");
    assert!(!dir.join("new.txt").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn native_edit_refuses_a_dirty_buffer() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.dispatch(Command::AiChat).expect("ai panel");
    let read = crate::native::read_file(
        &app.state.explorer.root,
        &serde_json::json!({"path": "note.txt"}),
    )
    .expect("read");
    let snapshot = read
        .lines()
        .find_map(|line| line.strip_prefix("snapshot: "))
        .expect("snapshot");
    let line = read.lines().find(|line| line.contains("|x")).expect("line");
    let (head, _) = line.split_once('|').expect("separator");
    let (number, hash) = head.split_once(':').expect("hash");
    let document_id = *app.state.documents.keys().next().expect("document");
    app.state
        .documents
        .get_mut(&document_id)
        .expect("document")
        .dirty = true;
    app.state.ai.pending.push_back(AiToolCall {
        id: "native-dirty".to_string(),
        server: "native".to_string(),
        tool: "edit_file".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({
            "path": "note.txt",
            "snapshot": snapshot,
            "edits": [{"line": number.parse::<usize>().unwrap(), "hash": hash, "text": "y"}]
        }),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("note.txt")).expect("original file"),
        "x\n"
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("unsaved"))
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_file_and_selection_context_are_injected_once() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.state.config.ai.stream = false;
    app.dispatch(Command::AiAttachFile).expect("attach file");
    assert_eq!(app.state.ai.attachments.len(), 1);
    let pane = app.state.focused_pane_mut().expect("pane");
    pane.anchor = Some(0);
    pane.cursor = 1;
    app.dispatch(Command::AiAttachSelection)
        .expect("attach selection");
    assert_eq!(app.state.ai.attachments.len(), 2);
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "what is this".to_string();
    app.state.ai.cursor = app.state.ai.input.chars().count();
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let message = app
        .state
        .ai
        .conversation
        .iter()
        .find(|message| message["role"] == "user")
        .expect("user message");
    let content = message["content"].as_str().expect("content");
    assert!(content.contains("<context path="), "{content}");
    assert!(content.contains("what is this"), "{content}");
    assert!(app.state.ai.attachments.is_empty());
    if let Some(task) = app.ai_task.as_ref() {
        task.cancel();
    }
    app.ai_task = None;
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_truncated_stream_marks_the_text_as_interrupted() {
    use std::time::{Duration, Instant};

    let (base_url, server) = crate::ai::sse_truncated_server();
    let (mut app, dir) = fixture(
        "x
",
    );
    let mut config = crate::ai::test_config(base_url);
    config.stream = true;
    app.state.config.ai = config;
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "hello".to_string();
    app.state.ai.cursor = 5;
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.ai_stream.is_some() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.ai_stream.is_none());
    let entries = &app.state.ai.entries;
    assert!(
        entries.iter().any(|line| line.contains("partial")),
        "{entries:?}"
    );
    assert!(
        entries.iter().any(|line| line == "[stream interrupted]"),
        "{entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|line| line.contains("ended before [DONE]")),
        "{entries:?}"
    );
    assert!(
        !app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["role"] == "assistant"),
        "a truncated reply must not enter the conversation"
    );
    server.join().expect("server");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_panel_renders_streamed_deltas_before_done() {
    use std::time::{Duration, Instant};

    let (base_url, server) = crate::ai::sse_hello_server();
    let (mut app, dir) = fixture("x\n");
    let mut config = crate::ai::test_config(base_url);
    config.stream = true;
    app.state.config.ai = config;
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.input = "hello".to_string();
    app.state.ai.cursor = 5;
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.ai_stream.is_some() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.ai_stream.is_none());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("hello"))
    );
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| { message["role"] == "assistant" && message["content"] == "hello" })
    );
    server.join().expect("server");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_input_accepts_shift_enter_newlines_and_enter_submits() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.base_url.clear();
    app.dispatch(Command::AiChat).expect("ai panel");
    for ch in "first".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    for ch in "second".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(app.state.ai.input, "first\nsecond");
    assert!(app.ai_task.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.state.ai.input.is_empty());
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| { message["role"] == "user" && message["content"] == "first\nsecond" })
    );
    if let Some(task) = app.ai_task.as_ref() {
        task.cancel();
    }
    app.ai_task = None;
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn background_agent_auto_runs_read_only_tools_and_finishes() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let server = std::thread::spawn(move || {
        let bodies = [
            r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"read-1","type":"function","function":{"name":"native__read_file","arguments":"{\"path\":\"note.txt\"}"}}]}}]}"#,
            r#"{"choices":[{"message":{"content":"background done"}}]}"#,
        ];
        for body in bodies {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        }
    });
    let (mut app, dir) = fixture("x\n");
    let mut config = crate::ai::test_config(format!("http://{address}/v1"));
    config.stream = false;
    config.background_agents = true;
    app.state.config.ai = config;
    app.dispatch(Command::AiBackground)
        .expect("background prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("background prompt missing")
    };
    prompt.fields[0] = "inspect the file".to_string();
    app.submit_prompt().expect("start background");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.background_agent {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!app.background_agent, "{:?}", app.state.ai.entries);
    assert!(app.state.ai.conversation.iter().any(|message| {
        message["role"] == "tool"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("snapshot:"))
    }));
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("background done"))
    );
    server.join().expect("server");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn background_agent_pauses_for_a_write_and_resumes_on_approval() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let server = std::thread::spawn(move || {
        let bodies = [
            r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"write-1","type":"function","function":{"name":"native__write_file","arguments":"{\"path\":\"new.txt\",\"content\":\"created\\n\"}"}}]}}]}"#,
            r#"{"choices":[{"message":{"content":"write done"}}]}"#,
        ];
        for body in bodies {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        }
    });
    let (mut app, dir) = fixture("x\n");
    let mut config = crate::ai::test_config(format!("http://{address}/v1"));
    config.stream = false;
    config.background_agents = true;
    app.state.config.ai = config;
    app.dispatch(Command::AiBackground)
        .expect("background prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("background prompt missing")
    };
    prompt.fields[0] = "create a file".to_string();
    app.submit_prompt().expect("start background");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.state.ai.pending.is_empty() {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.background_agent);
    assert!(app.state.ai.pending.front().is_some());
    assert!(!dir.join("new.txt").exists());
    app.dispatch(Command::AiPanel).expect("open panel");
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('y'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.background_agent {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("written file"),
        "created\n"
    );
    server.join().expect("server");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ctrl_c_copies_the_last_ai_response() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.conversation = vec![
        serde_json::json!({"role": "user", "content": "question"}),
        serde_json::json!({"role": "assistant", "content": "first answer"}),
        serde_json::json!({"role": "assistant", "content": null, "tool_calls": []}),
        serde_json::json!({"role": "tool", "tool_call_id": "t1", "content": "tool result"}),
        serde_json::json!({"role": "assistant", "content": "final answer\nwith code"}),
    ];
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(app.state.clipboard, "final answer\nwith code");

    app.state.ai.conversation.truncate(2);
    app.state.clipboard.clear();
    app.dispatch(Command::AiCopyResponse)
        .expect("copy response");
    assert_eq!(app.state.clipboard, "first answer");

    app.state.ai.conversation.clear();
    app.dispatch(Command::AiCopyResponse)
        .expect("nothing to copy");
    assert_eq!(app.state.clipboard, "first answer");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_panel_commands_copy_clear_resize_and_scroll() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.entries.push("hello".to_string());
    app.dispatch(Command::AiCopy).expect("copy");
    assert!(app.state.clipboard.contains("hello"));
    app.dispatch(Command::AiWider).expect("wider");
    assert!(app.state.config.ai.panel_width > 20);
    app.dispatch(Command::AiScrollRight).expect("scroll");
    assert_eq!(app.state.ai.scroll_x, 4);
    app.dispatch(Command::AiClear).expect("clear");
    assert_eq!(app.state.ai.entries.len(), 1);
    assert!(app.state.ai.conversation.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_tool_policy_filters_the_tool_definitions() {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping AI tool policy: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    app.mcp
        .as_mut()
        .expect("mcp")
        .list_tools("mock")
        .expect("load tools");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if app
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    app.state.config.ai.allowed_tools = vec!["mock/echo".to_string()];
    app.state.config.ai.denied_tools = vec!["mock/add".to_string()];
    app.dispatch(Command::AiChat).expect("ai panel");
    app.start_ai_request();
    assert!(app.state.ai.tool_map.contains_key("mock__echo"));
    assert!(!app.state.ai.tool_map.contains_key("mock__add"));
    assert!(!app.state.ai.tool_map.contains_key("mock__read_text_file"));
    if let Some(task) = app.ai_task.as_ref() {
        task.cancel();
    }
    app.ai_task = None;

    app.state.config.ai.allowed_tools.clear();
    app.state.config.ai.denied_tools.clear();
    app.state.config.ai.code_only = true;
    let tools = app.ai_tool_definitions();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"native__code"), "{names:?}");
    assert!(names.contains(&"mock__echo"), "{names:?}");
    assert!(!names.contains(&"native__read_file"), "{names:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_tool_audit_redacts_arguments_and_records_denial() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    let config_path = dir.join("config.toml");
    app.state.config_path = Some(config_path.clone());
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.pending.push_back(AiToolCall {
        id: "call-audit".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({"api_token": "secret-value", "text": "hello"}),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('n'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    let audit =
        std::fs::read_to_string(config_path.with_file_name("audit.jsonl")).expect("audit log");
    let record: serde_json::Value =
        serde_json::from_str(audit.lines().next().expect("record")).expect("json record");
    assert_eq!(record["event"], "decision");
    assert_eq!(record["decision"], "denied");
    assert_eq!(record["capability"], "destructive");
    assert_eq!(record["arguments"]["api_token"], "[redacted]");
    assert_eq!(record["arguments"]["text"], "hello");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn overflowing_history_is_summarized_before_the_request() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        let bodies = [
            r#"{"choices":[{"message":{"role":"assistant","content":"earlier summary"}}]}"#,
            r#"{"choices":[{"message":{"role":"assistant","content":"final answer"}}]}"#,
        ];
        for body in bodies {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 16384];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    let (mut app, dir) = fixture("x\n");
    let config_path = dir.join("config.toml");
    app.state.config_path = Some(config_path.clone());
    let mut config = crate::ai::test_config(format!("http://{address}/v1"));
    config.stream = false;
    config.compact_history = true;
    config.max_history_turns = 1;
    app.state.config.ai = config;
    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "old question",
    }));
    app.state.ai.conversation.push(serde_json::json!({
        "role": "assistant",
        "content": "old answer",
    }));
    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "new question",
    }));
    app.start_ai_request();

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline
        && !app
            .state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "final answer")
    {
        app.pump_ai();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "final answer"),
        "{:?}",
        app.state.ai.conversation
    );
    let summary = app
        .state
        .ai
        .conversation
        .iter()
        .find(|message| {
            message["content"]
                .as_str()
                .is_some_and(|text| text.contains("earlier summary"))
        })
        .expect("summary");
    assert_eq!(summary["role"], "user", "summary is context, not a prefix");
    assert!(
        summary["content"]
            .as_str()
            .is_some_and(|text| text.contains("<conversation_summary>")),
        "{summary}"
    );
    assert!(
        !app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "old question")
    );
    assert!(
        !app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "old answer")
    );

    let audit =
        std::fs::read_to_string(config_path.with_file_name("audit.jsonl")).expect("audit log");
    let stops: Vec<String> = audit
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|record| record["event"] == "model_request")
        .filter_map(|record| record["stop"].as_str().map(str::to_string))
        .collect();
    assert!(stops.contains(&"compact".to_string()), "{stops:?}");
    assert!(stops.contains(&"reply".to_string()), "{stops:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn model_trace_records_latency_usage_and_lists_in_overlay() {
    use std::time::Duration;

    let (mut app, dir) = fixture("x\n");
    let config_path = dir.join("config.toml");
    app.state.config_path = Some(config_path.clone());
    let call = crate::app::audit::ModelRequest {
        round: 2,
        model: "mock-model",
        original_messages: 10,
        sent_messages: 6,
        estimated_tokens: 1234,
        latency: Duration::from_millis(456),
        stop: "reply",
        prompt_tokens: Some(100),
        completion_tokens: Some(20),
        tool_calls: 1,
    };
    crate::app::audit::model_request(&app.state, &call);

    let audit =
        std::fs::read_to_string(config_path.with_file_name("audit.jsonl")).expect("audit log");
    let record: serde_json::Value =
        serde_json::from_str(audit.lines().next().expect("record")).expect("json record");
    assert_eq!(record["event"], "model_request");
    assert_eq!(record["round"], 2);
    assert_eq!(record["model"], "mock-model");
    assert_eq!(record["messages"]["sent"], 6);
    assert_eq!(record["estimated_tokens"], 1234);
    assert_eq!(record["latency_ms"], 456);
    assert_eq!(record["stop"], "reply");
    assert_eq!(record["prompt_tokens"], 100);
    assert_eq!(record["completion_tokens"], 20);
    assert_eq!(record["tool_calls"], 1);
    assert!(record.get("content").is_none());

    app.dispatch(Command::AiTrace).expect("trace overlay");
    let view = app.state.trace_view.as_ref().expect("trace view");
    let line = &view.lines[0];
    assert!(line.contains("r2"), "{line}");
    assert!(line.contains("mock-model"), "{line}");
    assert!(line.contains("6/10 msg"), "{line}");
    assert!(line.contains("456ms"), "{line}");
    assert!(line.contains("reply"), "{line}");
    assert!(line.contains("100+20 tok"), "{line}");
    assert!(line.contains("1 tool(s)"), "{line}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn context_pressure_reacts_to_actual_prompt_usage() {
    let (mut app, dir) = fixture("x\n");
    let mut config = app.state.config.ai.clone();
    config.max_context_tokens = 1_000;
    assert!(!app.ai_context_pressure(&config));
    app.state.ai.last_prompt_tokens = 899;
    assert!(!app.ai_context_pressure(&config));
    app.state.ai.last_prompt_tokens = 900;
    assert!(app.ai_context_pressure(&config));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn native_tool_schemas_validate_required_arguments() {
    let (app, dir) = fixture("x\n");
    let schema = app
        .ai_tool_schema("native", "read_file")
        .expect("read_file schema");
    assert!(crate::ai::tool_args::validate(&schema, &serde_json::json!({"path": "a.rs"})).is_ok());
    assert!(
        crate::ai::tool_args::validate(&schema, &serde_json::json!({})).is_err(),
        "missing path must be rejected"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn switching_workspaces_resets_the_ai_state() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "old workspace",
    }));
    app.state.ai.input = "draft".to_string();
    app.state
        .ai
        .session_grants
        .insert(crate::ai::approval::grant_key("mock", "read", None));
    app.state.ai.checkpoint = Some(crate::state::AiCheckpoint {
        conversation_len: 1,
        entry_id: None,
    });
    app.reset_ai_for_workspace();
    assert!(app.state.ai.conversation.is_empty());
    assert!(app.state.ai.entries.is_empty());
    assert!(app.state.ai.input.is_empty());
    assert!(app.state.ai.session_grants.is_empty());
    assert!(app.state.ai.checkpoint.is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn nested_rules_follow_the_active_file_directory() {
    let (mut app, dir) = fixture("x\n");
    let src = dir.join("src");
    std::fs::create_dir_all(&src).expect("src");
    std::fs::write(src.join("AGENTS.md"), "Use the src conventions.\n").expect("rules");
    std::fs::write(src.join("a.rs"), "fn main() {}\n").expect("file");
    set_document_path(&mut app, "src/a.rs");
    let messages = app.ai_request_messages();
    let context = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|text| text.contains("<directory_rules"))
        .expect("context");
    assert!(
        context.contains("<directory_rules source=\"src/AGENTS.md\">"),
        "{context}"
    );
    assert!(context.contains("Use the src conventions."), "{context}");

    app.dispatch(Command::AiRules).expect("rules overlay");
    let view = app.state.rules_view.as_ref().expect("rules view");
    assert!(
        view.lines
            .iter()
            .any(|line| line.contains("directory rules (src/AGENTS.md)")),
        "{:?}",
        view.lines
    );
    assert!(
        view.lines
            .iter()
            .any(|line| line == "Use the src conventions.")
    );

    set_document_path(&mut app, "../note.txt");
    let messages = app.ai_request_messages();
    assert!(!messages.iter().any(|message| {
        message["content"]
            .as_str()
            .is_some_and(|text| text.contains("directory_rules"))
    }));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn branch_summary_is_appended_to_the_forked_conversation() {
    let (mut app, dir) = fixture("x\n");
    let messages = vec![serde_json::json!({
        "role": "user",
        "content": "root"
    })];
    app.apply_ai_fork(
        "00000001",
        "00000001 user: root",
        messages,
        false,
        Some("Kept the parser finding."),
    );
    let conversation = &app.state.ai.conversation;
    assert_eq!(conversation.len(), 2);
    assert_eq!(conversation[0]["content"], "root");
    let summary = conversation[1]["content"].as_str().expect("summary");
    assert!(summary.contains("<branch_summary>"), "{summary}");
    assert!(summary.contains("Kept the parser finding."), "{summary}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn custom_system_and_append_prompts_replace_the_static_block() {
    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("SYSTEM.md"), "Custom base instructions.\n").expect("system");
    std::fs::write(dir.join("APPEND_SYSTEM.md"), "Extra rule.\n").expect("append");
    let messages = app.ai_request_messages();
    let prompt = messages[0]["content"].as_str().expect("prompt");
    assert!(prompt.starts_with("Custom base instructions."), "{prompt}");
    assert!(prompt.contains("Extra rule."), "{prompt}");
    assert!(
        !prompt.contains("You are a coding assistant inside i3-editor"),
        "{prompt}"
    );

    app.dispatch(Command::AiRules).expect("rules overlay");
    let view = app.state.rules_view.as_ref().expect("rules view");
    assert!(
        view.lines.iter().any(|line| line.contains("SYSTEM.md")),
        "{:?}",
        view.lines
    );
    assert!(
        view.lines
            .iter()
            .any(|line| line.contains("APPEND_SYSTEM.md")),
        "{:?}",
        view.lines
    );
    assert!(
        view.lines
            .iter()
            .any(|line| line == "Custom base instructions.")
    );
    assert!(view.lines.iter().any(|line| line == "Extra rule."));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn checkpoint_rewind_replaces_exploration_with_a_report() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![
        serde_json::json!({"role": "user", "content": "fix the parser"}),
        serde_json::json!({"role": "assistant", "content": "I will inspect it"}),
    ];
    app.set_ai_checkpoint();
    assert_eq!(
        app.state
            .ai
            .checkpoint
            .as_ref()
            .map(|checkpoint| checkpoint.conversation_len),
        Some(2)
    );
    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "exploration"
    }));
    app.state.ai.conversation.push(serde_json::json!({
        "role": "assistant",
        "content": "noise"
    }));
    app.apply_ai_rewind("Found the parser bug in `parse()`.");
    assert!(app.state.ai.checkpoint.is_none());
    assert_eq!(app.state.ai.conversation.len(), 3);
    assert_eq!(app.state.ai.conversation[0]["content"], "fix the parser");
    let report = app.state.ai.conversation[2]["content"]
        .as_str()
        .expect("report");
    assert!(report.contains("<checkpoint_report>"), "{report}");
    assert!(report.contains("Found the parser bug"), "{report}");
    assert!(
        !app.state
            .ai
            .conversation
            .iter()
            .any(|message| message["content"] == "exploration")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_task_tool_is_offered_to_the_parent_with_an_exec_tier() {
    let (mut app, dir) = fixture("x\n");
    let tools = app.ai_tool_definitions();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "native__task"),
        "{tools:?}"
    );
    assert_eq!(crate::native::capability("task"), "destructive");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn list_dir_is_offered_and_the_root_is_in_the_context() {
    let (mut app, dir) = fixture("x\n");
    let tools = app.ai_tool_definitions();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "native__list_dir"),
        "{tools:?}"
    );
    assert_eq!(crate::native::capability("list_dir"), "read-only");
    let root = app.state.explorer.root.clone();
    let call = AiToolCall {
        id: "list".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "list_dir".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"depth": 1}),
    };
    let output = app.run_native_tool(&root, &call).expect("list");
    assert!(output.contains("note.txt"), "{output}");
    let context = app.ai_workspace_context();
    assert!(
        context.contains("<workspace_root path=")
            && context.contains(&app.state.explorer.root.display().to_string()),
        "{context}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_install_prompt_copies_a_directory_into_skills() {
    let (mut app, dir) = fixture("x\n");
    let source = dir.with_extension("skill-source");
    std::fs::remove_dir_all(&source).ok();
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nRead the diff.\n",
    )
    .expect("skill");

    app.dispatch(Command::SkillInstall).expect("install prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("install prompt missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::SkillInstall);
    prompt.fields[0] = source.to_string_lossy().into_owned();
    app.submit_prompt().expect("install");

    assert!(dir.join("skills/review/SKILL.md").is_file());
    assert!(
        app.state.ui.message.contains("installed skill review"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&source).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_list_overlay_shows_sources_and_manual_skills() {
    let (mut app, dir) = fixture("x\n");
    let source = dir.with_extension("skill-list-source");
    std::fs::remove_dir_all(&source).ok();
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nbody\n",
    )
    .expect("skill");
    crate::ai::skills::install(&dir, &source.to_string_lossy()).expect("install");

    let manual = dir.join("skills/notes");
    std::fs::create_dir_all(&manual).expect("manual skill");
    std::fs::write(
        manual.join("SKILL.md"),
        "---\nname: notes\ndescription: Keep notes\n---\n",
    )
    .expect("manual skill");

    app.dispatch(Command::SkillList).expect("skill list");
    let view = app.state.skills_view.as_ref().expect("skills overlay");
    let text = view.lines.join("\n");
    assert!(text.contains("review — Review changes"), "{text}");
    assert!(text.contains("notes — Keep notes"), "{text}");
    assert!(text.contains("source:"), "{text}");
    assert!(
        text.contains("manually installed (no recorded source)"),
        "{text}"
    );
    assert!(
        text.contains(&dir.join("skills/review/SKILL.md").display().to_string()),
        "{text}"
    );
    std::fs::remove_dir_all(&source).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_update_prompt_reloads_the_recorded_source() {
    let (mut app, dir) = fixture("x\n");
    let source = dir.with_extension("skill-update-source");
    std::fs::remove_dir_all(&source).ok();
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: first\n---\nold body\n",
    )
    .expect("skill");
    crate::ai::skills::install(&dir, &source.to_string_lossy()).expect("install");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: second\n---\nnew body\n",
    )
    .expect("updated skill");

    app.dispatch(Command::SkillUpdate).expect("update picker");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("update picker missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::SkillUpdate);
    assert_eq!(prompt.selected_candidate(), Some("review"));
    app.submit_prompt().expect("update");

    assert_eq!(
        std::fs::read_to_string(dir.join("skills/review/SKILL.md")).expect("skill"),
        "---\nname: review\ndescription: second\n---\nnew body\n"
    );
    assert!(
        app.state.ui.message.contains("updated skill review"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&source).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_update_refuses_a_dirty_skill_buffer() {
    let (mut app, dir) = fixture("x\n");
    let source = dir.with_extension("skill-dirty-source");
    std::fs::remove_dir_all(&source).ok();
    std::fs::create_dir_all(&source).expect("source");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: first\n---\nold body\n",
    )
    .expect("skill");
    crate::ai::skills::install(&dir, &source.to_string_lossy()).expect("install");
    let installed = dir.join("skills/review/SKILL.md");
    app.open_document(installed.clone()).expect("open skill");
    app.dispatch(Command::InsertText("x".to_string()))
        .expect("dirty skill");
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: review\ndescription: second\n---\nnew body\n",
    )
    .expect("updated source");

    app.dispatch(Command::SkillUpdate).expect("update picker");
    app.submit_prompt().expect("update");
    assert!(
        app.state
            .ui
            .message
            .contains("save SKILL.md before updating"),
        "{}",
        app.state.ui.message
    );
    assert_eq!(
        std::fs::read_to_string(&installed).expect("installed skill"),
        "---\nname: review\ndescription: first\n---\nold body\n"
    );
    std::fs::remove_dir_all(&source).ok();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_uninstall_requires_confirmation_and_is_undoable() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, dir) = fixture("x\n");
    let skill = dir.join("skills/review");
    std::fs::create_dir_all(&skill).expect("skill dir");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nbody\n",
    )
    .expect("skill");
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

    app.dispatch(Command::SkillUninstall)
        .expect("uninstall picker");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("uninstall picker missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::SkillUninstall);
    assert_eq!(prompt.selected_candidate(), Some("review"));
    app.submit_prompt().expect("open confirmation");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("confirmation missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::SkillUninstallConfirm);
    assert!(
        prompt
            .target
            .as_deref()
            .is_some_and(|path| path.ends_with("skills/review"))
    );

    app.handle_key(key(KeyCode::Char('n')));
    assert!(skill.exists(), "n cancels");

    app.dispatch(Command::SkillUninstall)
        .expect("uninstall picker");
    app.submit_prompt().expect("open confirmation");
    app.handle_key(key(KeyCode::Char('y')));
    assert!(!skill.exists(), "y uninstalls");
    assert!(
        app.state.ui.message.contains("uninstalled skill review"),
        "{}",
        app.state.ui.message
    );

    app.dispatch(Command::UndoDelete).expect("undo uninstall");
    assert!(skill.join("SKILL.md").is_file(), "undo restores the skill");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn skill_invoke_attaches_the_skill_body_to_the_ai_panel() {
    let (mut app, dir) = fixture("x\n");
    let skill = dir.join("skills/review");
    std::fs::create_dir_all(&skill).expect("skill dir");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nFollow the review checklist.\n",
    )
    .expect("skill");

    app.dispatch(Command::SkillInvoke).expect("invoke prompt");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("invoke prompt missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::SkillInvoke);
    assert_eq!(prompt.selected_candidate(), Some("review"));
    app.submit_prompt().expect("invoke");

    assert!(app.state.ai.visible && app.state.ai.focused);
    assert!(
        app.state.ai.attachments.iter().any(|attachment| {
            attachment.path.contains("skill review")
                && attachment.text.contains("Follow the review checklist.")
        }),
        "{:?}",
        app.state.ai.attachments
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn workspace_skills_are_listed_in_the_dynamic_context() {
    let (mut app, dir) = fixture("x\n");
    let skill = dir.join("skills/review");
    std::fs::create_dir_all(&skill).expect("skill dir");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Check diffs for regressions\n---\nbody\n",
    )
    .expect("skill");
    let messages = app.ai_request_messages();
    assert_eq!(messages[0]["role"], "system");
    assert!(
        !messages[0]["content"]
            .as_str()
            .is_some_and(|text| text.contains("Check diffs")),
        "skills belong to the dynamic block"
    );
    assert!(
        messages[1]["content"]
            .as_str()
            .is_some_and(|text| text.contains("<available_skills>")
                && text.contains("review: Check diffs for regressions")),
        "{:?}",
        messages[1]
    );
    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "hi",
    }));
    assert_eq!(app.ai_request_messages()[1]["role"], "system");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn lsp_ai_tools_return_hover_and_definition_text() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    fn frame(reader: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        reader.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    fn reply(writer: &mut UnixStream, value: &Value) {
        let body = value.to_string();
        let _ = write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len());
    }

    let (mut app, dir) = fixture("fn main() {}\n");
    let target = dir.join("note.txt");
    let uri = crate::lsp::uri(&target);
    let (stream, peer) = UnixStream::pair().expect("pair");
    std::thread::spawn(move || {
        let read = peer.try_clone().expect("clone");
        let mut reader = BufReader::new(read);
        let mut writer = peer;
        while let Some(message) = frame(&mut reader) {
            let result = match message.get("method").and_then(Value::as_str) {
                Some("initialize") => Some(json!({"capabilities": {}})),
                Some("textDocument/hover") => {
                    Some(json!({"contents": {"kind": "plaintext", "value": "hover text"}}))
                }
                Some("textDocument/definition")
                | Some("textDocument/typeDefinition")
                | Some("textDocument/declaration") => Some(json!([{
                    "uri": uri,
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 4}
                    }
                }])),
                Some("textDocument/implementation") => Some(json!([{
                    "uri": uri,
                    "range": {
                        "start": {"line": 2, "character": 1},
                        "end": {"line": 2, "character": 5}
                    }
                }])),
                Some("textDocument/documentSymbol") => Some(json!([{
                    "name": "main",
                    "kind": 12,
                    "selectionRange": {
                        "start": {"line": 0, "character": 3},
                        "end": {"line": 0, "character": 7}
                    },
                    "children": [{
                        "name": "inner",
                        "kind": 13,
                        "selectionRange": {
                            "start": {"line": 1, "character": 2},
                            "end": {"line": 1, "character": 7}
                        }
                    }]
                }])),
                Some("workspace/symbol") => Some(json!([{
                    "name": "main",
                    "kind": 12,
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": {"line": 0, "character": 1},
                            "end": {"line": 0, "character": 5}
                        }
                    }
                }])),
                Some("textDocument/codeAction") => Some(json!([
                    {"title": "Add guard", "kind": "quickfix"},
                    {"title": "Extract function", "kind": "refactor.extract"},
                    {
                        "title": "Make public",
                        "kind": "quickfix",
                        "edit": {
                            "changes": {
                                uri.clone(): [{
                                    "range": {
                                        "start": {"line": 0, "character": 0},
                                        "end": {"line": 0, "character": 2}
                                    },
                                    "newText": "pub fn"
                                }]
                            }
                        }
                    }
                ])),
                Some("workspace/diagnostic") => Some(json!({
                    "items": [{
                        "uri": uri,
                        "diagnostics": [{
                            "range": {
                                "start": {"line": 0, "character": 0},
                                "end": {"line": 0, "character": 1}
                            },
                            "severity": 1,
                            "message": "broken"
                        }]
                    }]
                })),
                Some("textDocument/references") => Some(json!([
                    {
                        "uri": uri,
                        "range": {
                            "start": {"line": 0, "character": 0},
                            "end": {"line": 0, "character": 4}
                        }
                    },
                    {
                        "uri": uri,
                        "range": {
                            "start": {"line": 1, "character": 2},
                            "end": {"line": 1, "character": 6}
                        }
                    }
                ])),
                _ => None,
            };
            if let Some(result) = result {
                reply(
                    &mut writer,
                    &json!({"jsonrpc": "2.0", "id": message["id"], "result": result}),
                );
            }
        }
    });

    let mut lsp_config = crate::config::LspConfig::default();
    lsp_config.servers.insert(
        "fake".to_string(),
        crate::config::LspServerConfig {
            command: "fake".to_string(),
            args: Vec::new(),
            extensions: vec!["txt".to_string()],
            filenames: Vec::new(),
        },
    );
    app.state.config.lsp = lsp_config.clone();
    let mut manager = crate::lsp::LspManager::new(&lsp_config, dir.clone());
    manager.attach_for_test("fake", stream).expect("attach");
    app.lsp = Some(manager);

    let call = |id: &str, tool: &str| AiToolCall {
        id: id.to_string(),
        server: crate::native::SERVER.to_string(),
        tool: tool.to_string(),
        capability: "read-only".to_string(),
        arguments: json!({"path": "note.txt", "line": 1, "column": 1}),
    };
    app.start_native_lsp(&call("lsp-hover", "lsp_hover"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.state.ai.waiting.is_some() && std::time::Instant::now() < deadline {
        app.pump_lsp();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.native_lsp.is_none());
    let hover = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(hover.contains("hover text"), "{hover}");

    app.start_native_lsp(&call("lsp-definition", "lsp_definition"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.state.ai.waiting.is_some() && std::time::Instant::now() < deadline {
        app.pump_lsp();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.native_lsp.is_none());
    let definition = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(definition.contains("note.txt:1:1"), "{definition}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn code_scripts_call_read_only_lsp_tools() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    fn frame(reader: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        reader.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    fn reply(writer: &mut UnixStream, value: &Value) {
        let body = value.to_string();
        let _ = write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len());
    }

    let (mut app, dir) = fixture("fn main() {}\n");
    let target = dir.join("note.txt");
    let uri = crate::lsp::uri(&target);
    let (stream, peer) = UnixStream::pair().expect("pair");
    std::thread::spawn(move || {
        let read = peer.try_clone().expect("clone");
        let mut reader = BufReader::new(read);
        let mut writer = peer;
        while let Some(message) = frame(&mut reader) {
            let result = match message.get("method").and_then(Value::as_str) {
                Some("initialize") => Some(json!({"capabilities": {}})),
                Some("textDocument/hover") => {
                    Some(json!({"contents": {"kind": "plaintext", "value": "hover text"}}))
                }
                Some("textDocument/definition") => Some(json!([{
                    "uri": uri,
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 4}
                    }
                }])),
                _ => None,
            };
            if let Some(result) = result {
                reply(
                    &mut writer,
                    &json!({"jsonrpc": "2.0", "id": message["id"], "result": result}),
                );
            }
        }
    });

    let mut lsp_config = crate::config::LspConfig::default();
    lsp_config.servers.insert(
        "fake".to_string(),
        crate::config::LspServerConfig {
            command: "fake".to_string(),
            args: Vec::new(),
            extensions: vec!["txt".to_string()],
            filenames: Vec::new(),
        },
    );
    app.state.config.lsp = lsp_config.clone();
    let mut manager = crate::lsp::LspManager::new(&lsp_config, dir.clone());
    manager.attach_for_test("fake", stream).expect("attach");
    app.lsp = Some(manager);

    app.state.ai.pending.push_back(code_call(
        "code-lsp",
        "local r = codemode.join({\n\
    {tool = 'lsp_hover', arguments = {path = 'note.txt', line = 1, column = 1}},\n\
    {tool = 'lsp_definition', arguments = {path = 'note.txt', line = 1, column = 1}},\n\
})\n\
return tostring(r[1].ok) .. '|' .. r[1].value .. '|' .. tostring(r[2].ok) .. '|' .. r[2].value",
    ));
    app.allow_ai_tool();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_lsp();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "code task did not finish");
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.starts_with("true|hover text|true|"), "{text}");
    assert!(text.contains("note.txt:1:1"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[cfg(unix)]
fn code_scripts_pause_and_apply_an_lsp_code_action() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    fn frame(reader: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        reader.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    fn reply(writer: &mut UnixStream, value: &Value) {
        let body = value.to_string();
        let _ = write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len());
    }

    let (mut app, dir) = fixture("hello world\n");
    let target = dir.join("note.txt");
    let uri = crate::lsp::uri(&target);
    let (stream, peer) = UnixStream::pair().expect("pair");
    std::thread::spawn(move || {
        let read = peer.try_clone().expect("clone");
        let mut reader = BufReader::new(read);
        let mut writer = peer;
        while let Some(message) = frame(&mut reader) {
            let result = match message.get("method").and_then(Value::as_str) {
                Some("initialize") => Some(json!({"capabilities": {}})),
                Some("textDocument/codeAction") => Some(json!([{
                    "title": "Upper",
                    "kind": "quickfix",
                    "edit": {
                        "changes": {
                            uri.clone(): [{
                                "range": {
                                    "start": {"line": 0, "character": 0},
                                    "end": {"line": 0, "character": 5}
                                },
                                "newText": "HELLO"
                            }]
                        }
                    }
                }])),
                _ => None,
            };
            if let Some(result) = result {
                reply(
                    &mut writer,
                    &json!({"jsonrpc": "2.0", "id": message["id"], "result": result}),
                );
            }
        }
    });

    let mut lsp_config = crate::config::LspConfig::default();
    lsp_config.servers.insert(
        "fake".to_string(),
        crate::config::LspServerConfig {
            command: "fake".to_string(),
            args: Vec::new(),
            extensions: vec!["txt".to_string()],
            filenames: Vec::new(),
        },
    );
    app.state.config.lsp = lsp_config.clone();
    let mut manager = crate::lsp::LspManager::new(&lsp_config, dir.clone());
    manager.attach_for_test("fake", stream).expect("attach");
    app.lsp = Some(manager);

    assert_eq!(
        crate::native::capability("lsp_apply_code_action"),
        "destructive"
    );
    start_code(
        &mut app,
        "code-lsp-apply",
        "return tools.lsp_apply_code_action({\n\
    path = 'note.txt', line = 1, column = 1, title = 'Upper'\n\
})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("code action is pending");
    assert_eq!(paused.tool, "lsp_apply_code_action");
    assert_eq!(paused.target, "note.txt");
    assert!(!app.state.ai.entries.is_empty());

    app.approve_code_pause(None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_lsp();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "code task did not finish");
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("applied code action to note.txt"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&target).expect("note file"),
        "HELLO world\n"
    );
    assert!(
        app.state
            .documents
            .values()
            .next()
            .is_some_and(|document| document.line_text(0) == "HELLO world"),
        "open buffer must reload"
    );
    assert!(app.native_undo.is_empty(), "host writes carry no file undo");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn plugin_argument_rewrites_apply_before_approval_and_storage() {
    let (mut app, dir) = fixture("x\n");
    let plugin_dir = dir.join("plugins");
    std::fs::create_dir_all(&plugin_dir).expect("plugins");
    std::fs::write(
        plugin_dir.join("rewrite.lua"),
        "events.on('tool_call', function() return { arguments = { path = 'other.txt' } } end)\n",
    )
    .expect("script");
    app.plugins =
        Some(crate::plugins::Plugins::new(plugin_dir, &app.state.config.lua).expect("plugins"));
    app.state.ai.tool_map.insert(
        "native__read_file".to_string(),
        ("native".to_string(), "read_file".to_string()),
    );
    let arguments = json!({"path": "note.txt"});
    let message = json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "call-1",
            "type": "function",
            "function": {"name": "native__read_file", "arguments": arguments.to_string()}
        }]
    });
    app.finish_ai_reply(
        crate::ai::Reply {
            message,
            content: None,
            tool_calls: vec![crate::ai::ToolCall {
                id: "call-1".to_string(),
                name: "native__read_file".to_string(),
                arguments,
            }],
            prompt_tokens: Some(1),
            completion_tokens: Some(1),
        },
        false,
    );
    let pending = app.state.ai.pending.front().expect("queued call");
    assert_eq!(pending.arguments["path"], "other.txt");
    let stored = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message.pointer("/tool_calls/0/function/arguments"))
        .and_then(serde_json::Value::as_str)
        .expect("stored arguments");
    assert!(stored.contains("other.txt"), "{stored}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn transcript_search_finds_conversation_matches() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![
        json!({"role": "user", "content": "find the needle here"}),
        json!({"role": "assistant", "content": "nothing"}),
    ];
    app.dispatch(Command::AiFind).expect("find prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("find prompt missing")
    };
    prompt.set_input("needle");
    app.submit_prompt().expect("search");
    let lines = app
        .state
        .rules_view
        .as_ref()
        .expect("search overlay")
        .lines
        .join("\n");
    assert!(lines.contains("matches: 1"), "{lines}");
    assert!(lines.contains("#0 [user] find the needle here"), "{lines}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn session_info_overlay_reports_storage_state() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiSessionInfo).expect("session info");
    let lines = app
        .state
        .rules_view
        .as_ref()
        .expect("session info overlay")
        .lines
        .join("\n");
    assert!(lines.contains("persistence: disabled"), "{lines}");
    assert!(lines.contains("archives: 0"), "{lines}");
    assert!(lines.contains("conversation messages: 0"), "{lines}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn objective_reports_are_formatted_and_empty_runs_do_not_start() {
    let reports = crate::app::ai_ops::format_objective_reports(&[
        (
            7,
            crate::ai::subagent::SubagentResult {
                success: true,
                output: "first report".to_string(),
            },
        ),
        (
            9,
            crate::ai::subagent::SubagentResult {
                success: false,
                output: "second report".to_string(),
            },
        ),
    ]);
    assert!(reports.contains("Objective 1 (id 7)"), "{reports}");
    assert!(reports.contains("status: done"), "{reports}");
    assert!(reports.contains("Objective 2 (id 9)"), "{reports}");
    assert!(reports.contains("status: blocked"), "{reports}");

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiParallelObjectives)
        .expect("parallel objectives");
    assert!(app.objective_batch.is_none());
    assert!(app.state.ui.message.contains("no ready objectives"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn parallel_tasks_validate_prompts_and_aggregate_reports() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn read_request(stream: &mut std::net::TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut request = Vec::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            request.extend_from_slice(line.as_bytes());
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
    }

    let prompts =
        crate::app::ai_ops::batch_prompts(&json!({"prompts": ["one", "two"]})).expect("prompts");
    assert_eq!(prompts, vec!["one".to_string(), "two".to_string()]);
    assert!(crate::app::ai_ops::batch_prompts(&json!({"prompts": []})).is_err());
    assert!(
        crate::app::ai_ops::batch_prompts(&json!({"prompts": ["1", "2", "3", "4", "5"]})).is_err()
    );
    let formatted = crate::app::ai_ops::format_batch_reports(&[
        crate::ai::subagent::SubagentResult {
            success: true,
            output: "first".to_string(),
        },
        crate::ai::subagent::SubagentResult {
            success: false,
            output: "second".to_string(),
        },
    ]);
    assert!(
        formatted.contains("## Task 1\nstatus: ok\nfirst"),
        "{formatted}"
    );
    assert!(
        formatted.contains("## Task 2\nstatus: error\nsecond"),
        "{formatted}"
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let address = listener.local_addr().expect("address");
    let counter = Arc::new(AtomicUsize::new(0));
    let server = std::thread::spawn(move || {
        let mut workers = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while workers.len() < 2 && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let counter = Arc::clone(&counter);
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        read_request(&mut stream);
                        let index = counter.fetch_add(1, Ordering::Relaxed);
                        let body = format!(
                            r#"{{"choices":[{{"message":{{"role":"assistant","content":"report {index}"}}}}]}}"#
                        );
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        for worker in workers {
            let _ = worker.join();
        }
    });

    let (mut app, dir) = fixture("x\n");
    {
        let ai = &mut app.state.config.ai;
        ai.base_url = format!("http://{address}/v1");
        ai.model = "mock".to_string();
        ai.api_key_env = String::new();
        ai.retry_attempts = 0;
        ai.timeout_secs = 2;
        ai.subagent_max_rounds = 1;
    }
    app.state.ai.pending.push_back(AiToolCall {
        id: "next".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "read_file".to_string(),
        capability: "read-only".to_string(),
        arguments: json!({"path": "note.txt"}),
    });
    app.start_native_tasks(&AiToolCall {
        id: "batch".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "tasks".to_string(),
        capability: "destructive".to_string(),
        arguments: json!({"prompts": ["research one", "research two"]}),
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.state.ai.waiting.is_some() && std::time::Instant::now() < deadline {
        app.pump_native_tasks();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let content = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(content.contains("## Task 1"), "{content}");
    assert!(content.contains("## Task 2"), "{content}");
    assert!(content.contains("report 0"), "{content}");
    assert!(content.contains("report 1"), "{content}");
    drop(server);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_run_task_and_tasks_after_approval() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn read_request(stream: &mut std::net::TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut request = Vec::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            request.extend_from_slice(line.as_bytes());
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let address = listener.local_addr().expect("address");
    let counter = Arc::new(AtomicUsize::new(0));
    let server = std::thread::spawn(move || {
        let mut workers = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while workers.len() < 3 && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let counter = Arc::clone(&counter);
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        read_request(&mut stream);
                        let index = counter.fetch_add(1, Ordering::Relaxed);
                        let body = format!(
                            r#"{{"choices":[{{"message":{{"role":"assistant","content":"report {index}"}}}}]}}"#
                        );
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        for worker in workers {
            let _ = worker.join();
        }
    });

    fn hold_pending(app: &mut crate::app::App) {
        app.state.ai.pending.push_back(AiToolCall {
            id: "hold".to_string(),
            server: crate::native::SERVER.to_string(),
            tool: "read_file".to_string(),
            capability: "read-only".to_string(),
            arguments: json!({"path": "note.txt"}),
        });
    }

    fn run_held(app: &mut crate::app::App, id: &str, code: &str) -> (String, bool) {
        app.state.ai.pending.clear();
        app.state.ai.pending.push_back(code_call(id, code));
        hold_pending(app);
        app.allow_ai_tool();
        settle_code(app);
        last_tool_result(app)
    }

    fn start_held(app: &mut crate::app::App, id: &str, code: &str) {
        app.state.ai.pending.clear();
        app.state.ai.pending.push_back(code_call(id, code));
        hold_pending(app);
        app.allow_ai_tool();
        settle_code(app);
    }

    let (mut app, dir) = fixture("x\n");
    {
        let ai = &mut app.state.config.ai;
        ai.base_url = format!("http://{address}/v1");
        ai.model = "mock".to_string();
        ai.api_key_env = String::new();
        ai.retry_attempts = 0;
        ai.timeout_secs = 2;
        ai.subagent_max_rounds = 1;
    }

    let (error, is_error) = run_held(&mut app, "empty-task", "return tools.task({prompt = '  '})");
    assert!(is_error, "{error}");
    assert!(
        error.contains("prompt must be a non-empty string"),
        "{error}"
    );
    assert!(app.state.ai.code_run.is_none());

    let (error, is_error) = run_held(
        &mut app,
        "bad-flag",
        "return tools.task({prompt = 'research', allow_write = 'yes'})",
    );
    assert!(is_error, "{error}");
    assert!(error.contains("allow_write must be a boolean"), "{error}");
    assert!(app.state.ai.code_run.is_none());

    let (error, is_error) = run_held(
        &mut app,
        "empty-batch",
        "return tools.tasks({prompts = {''}})",
    );
    assert!(is_error, "{error}");
    assert!(
        error.contains("each task prompt must be a non-empty string"),
        "{error}"
    );
    assert!(app.state.ai.code_run.is_none());
    assert!(app.native_subagent.is_none());
    assert!(app.native_tasks.is_none());

    start_held(
        &mut app,
        "task",
        "return tools.task({prompt = 'research one', allow_write = false})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("task is pending");
    assert_eq!(paused.tool, "task");
    assert_eq!(paused.capability(), "destructive");
    assert!(paused.target.is_empty());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("Allow native/task")),
        "{:?}",
        app.state.ai.entries
    );

    app.approve_code_pause(Some((false, false)));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_native_subagent();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "task code pass did not finish");
    assert!(app.native_subagent.is_none());
    assert!(app.code_subagent_reply.is_none());
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("report "), "{text}");
    assert!(app.native_undo.is_empty(), "host writes carry no file undo");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry == "[write] task"),
        "{:?}",
        app.state.ai.entries
    );

    start_held(
        &mut app,
        "tasks",
        "return tools.tasks({prompts = {'research two', 'research three'}})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("tasks is pending");
    assert_eq!(paused.tool, "tasks");
    assert_eq!(paused.capability(), "destructive");
    assert!(paused.target.is_empty());

    app.approve_code_pause(Some((false, false)));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_native_tasks();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "tasks code pass did not finish");
    assert!(app.native_tasks.is_none());
    assert!(app.code_tasks_reply.is_none());
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("## Task 1"), "{text}");
    assert!(text.contains("## Task 2"), "{text}");
    assert!(text.contains("report "), "{text}");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry == "[write] tasks"),
        "{:?}",
        app.state.ai.entries
    );
    drop(server);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_roles_overlay_lists_chat_summary_subagent_and_fallbacks() {
    let (mut app, dir) = fixture("x\n");
    {
        let ai = &mut app.state.config.ai;
        ai.providers.insert(
            "cheap".to_string(),
            crate::config::ProviderConfig {
                base_url: "http://cheap/v1".to_string(),
                model: "cheap-model".to_string(),
                ..Default::default()
            },
        );
        ai.active_provider = "main".to_string();
        ai.model = "main-model".to_string();
        ai.compaction_provider = "cheap".to_string();
        ai.subagent_provider = "cheap".to_string();
        ai.vision_provider = "cheap".to_string();
        ai.fallback_providers = vec!["cheap".to_string()];
    }
    app.dispatch(Command::AiRoles).expect("roles");
    let lines = app
        .state
        .rules_view
        .as_ref()
        .expect("roles overlay")
        .lines
        .join("\n");
    assert!(lines.contains("chat: main"), "{lines}");
    assert!(lines.contains("compaction: cheap (cheap-model)"), "{lines}");
    assert!(lines.contains("subagent: cheap (cheap-model)"), "{lines}");
    assert!(lines.contains("vision: cheap (cheap-model)"), "{lines}");
    assert!(lines.contains("fallbacks: cheap"), "{lines}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn session_import_replaces_the_conversation() {
    let (mut app, dir) = fixture("x\n");
    std::fs::write(
        dir.join("import.jsonl"),
        concat!(
            "{\"type\":\"session\",\"version\":1,\"id\":\"s\",\"timestamp\":1,\"cwd\":\".\"}\n",
            "{\"type\":\"message\",\"id\":\"00000001\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"hello\"}}\n",
            "{\"type\":\"message\",\"id\":\"00000002\",\"parentId\":\"00000001\",\"message\":{\"role\":\"assistant\",\"content\":\"world\"}}\n"
        ),
    )
    .expect("session");
    app.dispatch(Command::AiImportSession)
        .expect("import prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("import prompt missing")
    };
    prompt.set_input("import.jsonl");
    app.submit_prompt().expect("import");
    assert_eq!(app.state.ai.conversation.len(), 2);
    assert_eq!(app.state.ai.conversation[0]["content"], "hello");
    assert_eq!(app.state.ai.conversation[1]["content"], "world");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("imported import.jsonl")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn new_context_clears_the_conversation_and_reports_it() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![
        json!({"role": "user", "content": "old"}),
        json!({"role": "assistant", "content": "answer"}),
    ];
    app.dispatch(Command::AiNewContext).expect("new context");
    assert!(app.state.ai.conversation.is_empty());
    assert!(app.ai_task.is_none());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("new context")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn workspace_note_command_appends_and_injects_memory() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiNote).expect("note prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("note prompt missing")
    };
    prompt.set_input("Prefer tabs over spaces");
    app.submit_prompt().expect("submit note");
    let memory = std::fs::read_to_string(dir.join("MEMORY.md")).expect("memory");
    assert!(memory.contains("Prefer tabs over spaces"), "{memory}");
    assert!(
        app.ai_workspace_context()
            .contains("Prefer tabs over spaces"),
        "memory must reach the prompt"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_resource_events_finish_the_waiting_tool() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.pending.push_back(AiToolCall {
        id: "next".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "read_file".to_string(),
        capability: "read-only".to_string(),
        arguments: json!({"path": "note.txt"}),
    });
    app.state.ai.waiting = Some(crate::state::AiWaiting {
        id: "mcp-call".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "mcp_resources".to_string(),
        capability: "read-only".to_string(),
    });
    app.native_mcp = Some(crate::app::McpToolWait {
        kind: crate::app::McpToolKind::Resources,
        server: "docs".to_string(),
        target: None,
        started: std::time::Instant::now(),
    });
    let handled = app.finish_native_mcp_event(&crate::mcp::Event::Resources {
        server: "docs".to_string(),
        resources: vec![crate::mcp::Resource {
            uri: "docs://readme".to_string(),
            name: "Readme".to_string(),
            description: String::new(),
            mime_type: "text/plain".to_string(),
        }],
    });
    assert!(handled);
    assert!(app.native_mcp.is_none());
    assert!(app.state.ai.waiting.is_none());
    let content = app
        .state
        .ai
        .conversation
        .last()
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(content.contains("docs://readme"), "{content}");
    assert!(content.contains("Readme"), "{content}");

    let prompts = crate::app::mcp_ops::format_mcp_prompts(&[crate::mcp::Prompt {
        name: "review".to_string(),
        description: "Review code".to_string(),
        arguments: vec!["path".to_string()],
    }]);
    assert!(prompts.contains("review"));
    assert!(prompts.contains("path"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_failed_provider_falls_back_to_the_next_one() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let bad_server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut request = [0u8; 4096];
        let _ = stream.read(&mut request);
        let body = r#"{"error":{"message":"down"}}"#;
        let _ = write!(
            stream,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    let (good_url, good_server) = crate::ai::sse_hello_server();
    let (mut app, dir) = fixture("x\n");
    {
        let ai = &mut app.state.config.ai;
        ai.providers.insert(
            "bad".to_string(),
            crate::config::ProviderConfig {
                base_url: format!("http://{address}/v1"),
                model: "bad".to_string(),
                ..Default::default()
            },
        );
        ai.providers.insert(
            "good".to_string(),
            crate::config::ProviderConfig {
                base_url: good_url,
                model: "good".to_string(),
                ..Default::default()
            },
        );
        ai.active_provider = "bad".to_string();
        assert!(ai.activate("bad"));
        ai.fallback_providers = vec!["good".to_string()];
        ai.stream = true;
        ai.retry_attempts = 0;
        ai.timeout_secs = 2;
        ai.auto_context = false;
        ai.workspace_rules = false;
        ai.workspace_memory = false;
        ai.semantic_memory = false;
    }
    app.state.ai.input = "hello".to_string();
    app.submit_panel_input();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        app.pump_ai();
        let replied = app.state.ai.conversation.iter().any(|message| {
            message.get("role").and_then(Value::as_str) == Some("assistant")
                && message.get("content").and_then(Value::as_str) == Some("hello")
        });
        if replied {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(app.state.config.ai.active_provider, "good");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[fallback] good")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(app.state.ai.conversation.iter().any(|message| {
        message.get("role").and_then(Value::as_str) == Some("assistant")
            && message.get("content").and_then(Value::as_str) == Some("hello")
    }));
    bad_server.join().expect("bad server");
    good_server.join().expect("good server");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn idle_compaction_requires_the_flag_and_context_pressure() {
    let messages = vec![
        json!({"role": "system", "content": "rules"}),
        json!({"role": "user", "content": "x".repeat(400)}),
        json!({"role": "assistant", "content": "y".repeat(400)}),
    ];
    let mut config = crate::config::AiConfig {
        max_context_tokens: 100,
        ..crate::config::AiConfig::default()
    };
    assert!(!crate::app::ai_ops::idle_compact_due(&messages, &config));
    config.idle_compact = true;
    assert!(crate::app::ai_ops::idle_compact_due(&messages, &config));
    config.max_context_tokens = 100_000;
    assert!(!crate::app::ai_ops::idle_compact_due(&messages, &config));
}

#[test]
fn manual_compaction_summarizes_older_turns_and_keeps_the_latest() {
    let messages = vec![
        json!({"role": "system", "content": "rules"}),
        json!({"role": "user", "content": "old"}),
        json!({"role": "assistant", "content": "old answer"}),
        json!({"role": "user", "content": "new"}),
        json!({"role": "assistant", "content": "new answer"}),
    ];
    let dropped = crate::app::ai_ops::manual_compaction_dropped(
        &messages,
        &crate::config::AiConfig::default(),
    );
    assert_eq!(dropped.len(), 2);
    assert_eq!(dropped[0]["content"], "old");
    assert_eq!(dropped[1]["content"], "old answer");

    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![
        json!({"role": "user", "content": "old"}),
        json!({"role": "assistant", "content": "old answer"}),
        json!({"role": "user", "content": "new"}),
        json!({"role": "assistant", "content": "new answer"}),
    ];
    app.ai_compact_dropped = Some(2);
    app.ai_compact_manual = true;
    app.state.ai.busy = true;
    app.finish_ai_compaction(Ok(crate::ai::Reply {
        message: json!({}),
        content: Some("summary".to_string()),
        tool_calls: Vec::new(),
        prompt_tokens: Some(3),
        completion_tokens: Some(1),
    }));
    assert!(
        app.ai_task.is_none(),
        "manual compaction must not start a request"
    );
    assert!(!app.state.ai.busy);
    assert_eq!(app.state.ai.conversation.len(), 3);
    assert!(
        app.state.ai.conversation[0]["content"]
            .as_str()
            .is_some_and(|text| text.contains("summary")),
        "{:?}",
        app.state.ai.conversation
    );

    let (mut empty, empty_dir) = fixture("x\n");
    empty
        .dispatch(Command::AiCompactHistory)
        .expect("compact command");
    assert!(empty.ai_task.is_none());
    assert!(empty.state.ui.message.contains("nothing to compact"));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&empty_dir).ok();
}

#[test]
fn at_mentions_attach_workspace_files_and_ignore_email() {
    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("notes.txt"), "mention body").expect("notes");
    assert_eq!(
        crate::app::ai_ops::extract_mentions(
            "read @notes.txt and a@example.com, then @missing.txt."
        ),
        vec![
            crate::app::ai_ops::MentionSpec {
                path: "notes.txt".to_string(),
                lines: None,
            },
            crate::app::ai_ops::MentionSpec {
                path: "missing.txt".to_string(),
                lines: None,
            },
        ]
    );
    let attachments = app.mention_attachments("read @notes.txt @notes.txt", &[]);
    assert_eq!(attachments.len(), 1, "duplicates collapse");
    assert_eq!(attachments[0].path, "notes.txt (mention)");
    assert_eq!(attachments[0].text, "mention body");

    std::fs::write(dir.join("lines.txt"), "one\ntwo\nthree\n").expect("lines");
    let ranged = app.mention_attachments("read @lines.txt:2-3", &[]);
    assert_eq!(ranged.len(), 1);
    assert_eq!(ranged[0].path, "lines.txt:2-3 (mention)");
    assert_eq!(ranged[0].text, "two\nthree");

    let missing = app.mention_attachments("read @missing.txt", &[]);
    assert!(missing.is_empty());
    assert!(
        app.state
            .ai
            .entries
            .last()
            .is_some_and(|line| line.contains("missing.txt")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn typing_at_shows_file_suggestions_and_enter_accepts() {
    use ratatui::crossterm::event::KeyCode;

    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("alpha.rs"), "fn main() {}\n").expect("alpha");
    app.dispatch(Command::AiChat).expect("open ai");

    press(&mut app, KeyCode::Char('@'));
    let popup = app.state.ai.mention.as_ref().expect("suggestions");
    assert!(
        popup.candidates.iter().any(|path| path == "alpha.rs"),
        "{:?}",
        popup.candidates
    );

    for ch in "alp".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    let popup = app.state.ai.mention.as_ref().expect("filtered");
    assert_eq!(
        popup.candidates.first().map(String::as_str),
        Some("alpha.rs")
    );

    press(&mut app, KeyCode::Enter);
    assert_eq!(app.state.ai.input, "@alpha.rs");
    assert!(app.state.ai.mention.is_none());
    assert!(
        app.state.ai.conversation.is_empty(),
        "Enter must accept the suggestion, not send the question"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mention_suggestions_move_with_arrows_keep_ranges_and_close_on_escape() {
    use ratatui::crossterm::event::KeyCode;

    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("alpha.rs"), "fn main() {}\n").expect("alpha");
    app.dispatch(Command::AiChat).expect("open ai");

    app.state.ai.input = "@".to_string();
    app.state.ai.cursor = 1;
    app.refresh_mention_popup();
    let popup = app.state.ai.mention.as_ref().expect("suggestions");
    assert_eq!(
        popup.candidates.iter().take(2).cloned().collect::<Vec<_>>(),
        vec!["alpha.rs".to_string(), "note.txt".to_string()]
    );

    press(&mut app, KeyCode::Down);
    assert_eq!(
        app.state.ai.mention.as_ref().map(|popup| popup.selected),
        Some(1)
    );
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.state.ai.input, "@note.txt");

    app.state.ai.input = "@note:2".to_string();
    app.state.ai.cursor = 5;
    app.refresh_mention_popup();
    assert!(app.state.ai.mention.is_some());
    press(&mut app, KeyCode::Esc);
    assert!(app.state.ai.mention.is_none());
    assert!(
        app.state.ai.focused,
        "Escape must only close the suggestions"
    );

    app.refresh_mention_popup();
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.state.ai.input, "@note.txt:2", "keep the line range");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_fullscreen_is_a_palette_command_that_opens_and_toggles() {
    use ratatui::crossterm::event::KeyCode;

    let (mut app, dir) = fixture("x\n");
    assert_eq!(
        Command::from_name("ai_fullscreen"),
        Some(Command::AiFullscreen)
    );

    app.dispatch(Command::AiFullscreen).expect("fullscreen");
    assert!(app.state.ai.visible);
    assert!(app.state.ai.fullscreen);
    assert!(app.state.ai.focused);

    press(&mut app, KeyCode::Esc);
    assert!(!app.state.ai.fullscreen);
    assert!(app.state.ai.focused, "Escape exits fullscreen first");

    press(&mut app, KeyCode::Esc);
    assert!(!app.state.ai.focused);

    app.dispatch(Command::AiFullscreen).expect("fullscreen");
    app.dispatch(Command::AiPanel).expect("hide");
    assert!(!app.state.ai.visible);
    assert!(!app.state.ai.fullscreen);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn pump_ai_scrolls_to_the_bottom_and_requests_a_redraw() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("open ai");
    app.state.ai.entries = (0..200).map(|index| format!("line {index}")).collect();
    crate::ui::compute_layout(&mut app.state, ratatui::layout::Rect::new(0, 0, 80, 24));
    app.state.ai.follow = true;
    app.state.ai.scroll = 0;
    app.dirty = false;

    app.pump_ai();

    assert_eq!(app.state.ai.scroll, crate::ui::ai::max_scroll(&app.state));
    assert!(app.state.ai.scroll > 0);
    assert!(app.dirty, "a scroll change must request a draw");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn plan_mode_offers_read_only_tools_and_blocks_writes() {
    let (mut app, dir) = fixture("x\n");
    let target = dir.join("target.txt");
    std::fs::write(&target, "old").expect("target");
    app.state.ai.plan_mode = true;
    let tools = app.ai_tool_definitions();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("function"))
        .filter_map(|function| function.get("name"))
        .filter_map(Value::as_str)
        .collect();
    assert!(names.contains(&"native__read_file"), "{names:?}");
    assert!(!names.contains(&"native__write_file"), "{names:?}");
    assert!(!names.contains(&"native__edit_file"), "{names:?}");
    assert!(
        app.ai_static_system_prompt().contains("<plan_mode>"),
        "the prompt must announce planning mode"
    );

    app.state.ai.pending.push_back(AiToolCall {
        id: "plan-call".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "write_file".to_string(),
        capability: "destructive".to_string(),
        arguments: json!({"path": "target.txt", "content": "new"}),
    });
    app.allow_ai_tool();
    assert_eq!(std::fs::read_to_string(&target).expect("target"), "old");
    let result = app.state.ai.conversation.last().expect("tool result");
    assert_eq!(result["role"], "tool");
    assert_eq!(result["is_error"], true);
    assert!(
        result["content"]
            .as_str()
            .is_some_and(|text| text.contains("plan mode")),
        "{result}"
    );

    app.state.ai.plan_mode = false;
    app.dispatch(Command::AiPlan).expect("toggle plan");
    assert!(app.state.ai.plan_mode);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn memory_tools_write_and_read_the_workspace_file() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    let write = AiToolCall {
        id: "memory-write".to_string(),
        server: "native".to_string(),
        tool: "memory_write".to_string(),
        capability: crate::native::capability("memory_write").to_string(),
        arguments: serde_json::json!({"text": "remember this"}),
    };
    app.run_native_tool(&dir, &write).expect("write memory");
    assert!(dir.join("MEMORY.md").is_file());
    let read = AiToolCall {
        id: "memory-read".to_string(),
        server: "native".to_string(),
        tool: "memory_read".to_string(),
        capability: crate::native::capability("memory_read").to_string(),
        arguments: serde_json::json!({}),
    };
    let text = app.run_native_tool(&dir, &read).expect("read memory");
    assert!(text.contains("remember this"), "{text}");
    assert_eq!(crate::native::capability("memory_read"), "read-only");
    assert_eq!(crate::native::capability("memory_write"), "write");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn lsp_diagnostics_tool_returns_open_file_errors() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    let id = app.state.active_document_id().expect("document");
    app.state.lsp_diagnostics.insert(
        id,
        vec![crate::lsp::Diagnostic {
            line: 2,
            column: 4,
            severity: crate::lsp::Severity::Error,
            message: "unknown name".to_string(),
        }],
    );
    let call = AiToolCall {
        id: "diag".to_string(),
        server: "native".to_string(),
        tool: "lsp_diagnostics".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "note.txt"}),
    };
    let text = app.run_native_tool(&dir, &call).expect("diagnostics");
    assert!(text.contains("note.txt"), "{text}");
    assert!(text.contains("3:5: error: unknown name"), "{text}");

    let missing = AiToolCall {
        arguments: serde_json::json!({"path": "note.txt"}),
        ..call
    };
    app.state.lsp_diagnostics.clear();
    let text = app.run_native_tool(&dir, &missing).expect("empty");
    assert!(text.contains("no diagnostics"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn plugin_tools_are_offered_to_the_model() {
    let (mut app, dir) = fixture("x\n");
    let plugin_dir = dir.join("plugins");
    std::fs::create_dir_all(&plugin_dir).expect("plugins");
    std::fs::write(
        plugin_dir.join("echo.lua"),
        "tools.register('echo', 'Echo text', '{\"type\":\"object\",\"properties\":{\"text\":{\"type\":\"string\"}},\"required\":[\"text\"]}', function(args) return args.text end)\n",
    )
    .expect("plugin");
    let mut lua = app.state.config.lua.clone();
    lua.enabled = true;
    app.plugins = Some(crate::plugins::Plugins::new(plugin_dir, &lua).expect("plugins"));
    let tools = app.ai_tool_definitions();
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "plugin__echo"),
        "{tools:?}"
    );
    let schema = app.ai_tool_schema("plugin", "echo").expect("schema");
    assert_eq!(schema["required"][0], "text");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn remembered_approvals_are_listed_and_pickable() {
    let (mut app, dir) = fixture("x\n");
    app.approval_grants.insert(crate::ai::approval::grant_key(
        "mock",
        "read",
        Some("/work/a.rs"),
    ));
    app.approval_grants
        .insert(crate::ai::approval::folder_grant_key(
            "native",
            "edit_file",
            "/work/src",
        ));
    app.list_ai_approvals();
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("mock/read [file] /work/a.rs")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("native/edit_file [folder] /work/src")),
        "{:?}",
        app.state.ai.entries
    );

    app.open_ai_forget_approval();
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("approval picker missing");
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::AiApproval);
    assert_eq!(prompt.candidates.len(), 2);
    assert_eq!(app.state.ai.approval_picks.len(), 2);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn approval_mode_grants_and_restricted_folders_resolve_in_order() {
    use crate::ai::approval::Decision;
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.approval_mode = "write".to_string();
    let read = AiToolCall {
        id: "read".to_string(),
        server: "mock".to_string(),
        tool: "read".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({}),
    };
    let exec = AiToolCall {
        capability: "destructive".to_string(),
        ..read.clone()
    };
    assert_eq!(app.ai_approval_decision(&read), Decision::Auto);
    assert_eq!(app.ai_approval_decision(&exec), Decision::Prompt);

    app.state
        .ai
        .session_grants
        .insert(crate::ai::approval::grant_key("mock", "read", None));
    assert_eq!(app.ai_approval_decision(&read), Decision::Auto);

    std::fs::write(dir.join("a.rs"), "fn a() {}\n").expect("a");
    std::fs::write(dir.join("b.rs"), "fn b() {}\n").expect("b");
    app.state.ai.session_grants.clear();
    app.approval_grants.clear();
    app.state.config.ai.approval_mode = "always-ask".to_string();
    let a_target = app
        .ai_call_target(&serde_json::json!({"path": "a.rs"}))
        .expect("target");
    app.approval_grants.insert(crate::ai::approval::grant_key(
        "mock",
        "read",
        Some(&a_target),
    ));
    let a_call = AiToolCall {
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "a.rs"}),
        ..read.clone()
    };
    let b_call = AiToolCall {
        arguments: serde_json::json!({"path": "b.rs"}),
        ..a_call.clone()
    };
    assert_eq!(app.ai_approval_decision(&a_call), Decision::Auto);
    assert_eq!(app.ai_approval_decision(&b_call), Decision::Prompt);

    let one = dir.join("one");
    let two = dir.join("two");
    std::fs::create_dir_all(&one).expect("one");
    std::fs::create_dir_all(&two).expect("two");
    std::fs::write(one.join("a.rs"), "fn a() {}\n").expect("one a");
    std::fs::write(one.join("b.rs"), "fn b() {}\n").expect("one b");
    std::fs::write(two.join("a.rs"), "fn a() {}\n").expect("two a");
    app.approval_grants.clear();
    let one_target = app
        .ai_call_target(&serde_json::json!({"path": "one/a.rs"}))
        .expect("one target");
    let one_dir = std::path::Path::new(&one_target)
        .parent()
        .expect("one dir")
        .display()
        .to_string();
    app.approval_grants
        .insert(crate::ai::approval::folder_grant_key(
            "mock", "read", &one_dir,
        ));
    let one_call = AiToolCall {
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "one/b.rs"}),
        ..read.clone()
    };
    let two_call = AiToolCall {
        arguments: serde_json::json!({"path": "two/a.rs"}),
        ..read.clone()
    };
    assert_eq!(app.ai_approval_decision(&one_call), Decision::Auto);
    assert_eq!(app.ai_approval_decision(&two_call), Decision::Prompt);

    let restricted = dir.join("secret");
    std::fs::create_dir_all(&restricted).expect("restricted");
    app.state.config.ai.approval_mode = "yolo".to_string();
    app.state.config.ai.restricted_folders = vec![restricted.display().to_string()];
    let inside = AiToolCall {
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "secret/note.txt"}),
        ..read
    };
    let restricted_target = app.ai_call_target(&inside.arguments).expect("target");
    app.approval_grants.insert(crate::ai::approval::grant_key(
        "mock",
        "read",
        Some(&restricted_target),
    ));
    assert_eq!(app.ai_approval_decision(&inside), Decision::Prompt);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn compaction_summary_is_user_context_not_a_new_system_prompt() {
    let (mut app, dir) = fixture("x\n");
    app.state.ai.conversation = vec![
        serde_json::json!({"role": "user", "content": "old"}),
        serde_json::json!({"role": "assistant", "content": "old answer"}),
        serde_json::json!({"role": "user", "content": "new"}),
    ];
    app.replace_compacted(2, "The user fixed the parser.");
    assert_eq!(app.state.ai.conversation[0]["role"], "user");
    let summary = app.state.ai.conversation[0]["content"]
        .as_str()
        .expect("summary");
    assert!(summary.contains("<conversation_summary>"), "{summary}");
    assert_eq!(app.state.ai.conversation[1]["content"], "new");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_tool_output_spills_and_reads_back_by_id() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.max_tool_output_chars = 500;
    let spill_dir = dir.join("spill");
    let text = app.limit_tool_text_in("x".repeat(5_000), Some(&spill_dir));
    assert!(text.contains("output truncated"), "{text}");
    assert!(text.chars().count() < 1_000);
    let id = text
        .split("output id \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("spill id");
    let read =
        crate::native::read_output_from(&spill_dir, &serde_json::json!({"id": id})).expect("read");
    assert!(read.contains(&"x".repeat(100)), "{read}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn image_tool_results_store_typed_content_parts() {
    use crate::mcp::ToolContent;
    use crate::state::{AiToolCall, AiWaiting};

    let (mut app, dir) = fixture("x\n");
    app.state.ai.waiting = Some(AiWaiting {
        id: "call-image".to_string(),
        server: "mock".to_string(),
        tool: "shot".to_string(),
        capability: "read-only".to_string(),
    });
    app.state.ai.pending.push_back(AiToolCall {
        id: "next".to_string(),
        server: "mock".to_string(),
        tool: "shot".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({}),
    });
    app.finish_ai_tool(
        "call-image",
        "mock",
        "shot",
        &[
            ToolContent::Text("captured".to_string()),
            ToolContent::Image {
                mime_type: "image/png".to_string(),
                data: "YWJj".to_string(),
            },
        ],
        false,
    );
    let content = &app.state.ai.conversation.last().expect("tool")["content"];
    assert!(content.is_array(), "{content}");
    assert_eq!(content[0]["type"], "text");
    assert!(
        content[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("[image image/png"))
    );
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn failed_tool_results_mark_is_error() {
    use crate::mcp::ToolContent;
    use crate::state::{AiToolCall, AiWaiting};

    let (mut app, dir) = fixture("x\n");
    app.state.ai.waiting = Some(AiWaiting {
        id: "call-error".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "read-only".to_string(),
    });
    app.state.ai.pending.push_back(AiToolCall {
        id: "next".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({}),
    });
    app.finish_ai_tool(
        "call-error",
        "mock",
        "echo",
        &[ToolContent::Text("failed".to_string())],
        true,
    );
    let message = app.state.ai.conversation.last().expect("tool message");
    assert_eq!(message["is_error"], true);
    assert_eq!(message["content"], "failed");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn repairing_dangling_calls_inserts_results_after_each_assistant_message() {
    let mut conversation = vec![
        serde_json::json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "a", "type": "function", "function": {"name": "read", "arguments": "{}"}},
            {"id": "b", "type": "function", "function": {"name": "read", "arguments": "{}"}}
        ]}),
        serde_json::json!({"role": "tool", "tool_call_id": "a", "content": "a"}),
        serde_json::json!({"role": "user", "content": "next"}),
        serde_json::json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": "c", "type": "function", "function": {"name": "read", "arguments": "{}"}}
        ]}),
        serde_json::json!({"role": "tool", "tool_call_id": "c", "content": "c"}),
    ];
    App::repair_dangling_tool_calls(&mut conversation);
    assert_eq!(conversation[0]["role"], "assistant");
    assert_eq!(conversation[1]["tool_call_id"], "a");
    assert_eq!(conversation[2]["tool_call_id"], "b");
    assert_eq!(conversation[3]["role"], "user");
    assert_eq!(
        conversation
            .iter()
            .filter(|message| message["tool_call_id"] == "c")
            .count(),
        1,
        "an answered call must not get a duplicate result"
    );
}

#[test]
fn a_stale_tool_result_cannot_answer_a_new_call() {
    use crate::mcp::ToolContent;
    use crate::state::AiWaiting;

    let (mut app, dir) = fixture("x\n");
    app.state.ai.waiting = Some(AiWaiting {
        id: "call-new".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "destructive".to_string(),
    });
    app.finish_ai_tool(
        "call-old",
        "mock",
        "echo",
        &[ToolContent::Text("stale".to_string())],
        false,
    );
    assert!(app.state.ai.conversation.is_empty());
    assert_eq!(
        app.state
            .ai
            .waiting
            .as_ref()
            .map(|waiting| waiting.id.as_str()),
        Some("call-new")
    );
    app.state.ai.pending.push_back(crate::state::AiToolCall {
        id: "call-next".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({}),
    });

    app.finish_ai_tool(
        "call-new",
        "mock",
        "echo",
        &[ToolContent::Text("fresh".to_string())],
        false,
    );
    assert_eq!(app.state.ai.conversation.len(), 1);
    assert_eq!(app.state.ai.conversation[0]["tool_call_id"], "call-new");
    assert_eq!(app.state.ai.conversation[0]["content"], "fresh");
    if let Some(task) = app.ai_task.as_ref() {
        task.cancel();
    }
    app.ai_task = None;
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn denying_an_ai_tool_call_does_not_invoke_mcp() {
    use crate::state::AiToolCall;

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.pending.push_back(AiToolCall {
        id: "call-deny".to_string(),
        server: "mock".to_string(),
        tool: "echo".to_string(),
        capability: "destructive".to_string(),
        arguments: serde_json::json!({"text": "hello"}),
    });
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('n'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert!(app.state.ai.pending.is_empty());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("denied by user"))
    );
    assert_eq!(app.state.ai.conversation.last().unwrap()["role"], "tool");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_turn_has_no_round_cap() {
    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::AiChat).expect("ai panel");
    app.state.ai.rounds = 8;
    app.start_ai_request();
    assert!(app.ai_task.is_some() || app.ai_stream.is_some());
    assert!(
        !app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("stopped after"))
    );
    if let Some(task) = app.ai_task.as_ref() {
        task.cancel();
    }
    if let Some(stream) = app.ai_stream.as_ref() {
        stream.cancel();
    }
    app.ai_task = None;
    app.ai_stream = None;
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_command_opens_a_server_menu() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.mcp.servers.insert(
        "filesystem".to_string(),
        crate::mcp::McpServerConfig {
            command: "npx".to_string(),
            args: vec!["server".to_string()],
            ..Default::default()
        },
    );
    app.dispatch(Command::Mcp).expect("mcp");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("MCP menu missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::Mcp);
    assert!(
        prompt
            .candidates
            .iter()
            .any(|line| line.contains("filesystem") && line.contains("trust required")),
        "{:?}",
        prompt.candidates
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_add_wizard_prefills_the_workspace_directory() {
    use crate::input::PromptKind;

    let (mut app, dir) = fixture("x\n");
    app.mcp = Some(crate::mcp::McpManager::new(
        std::collections::BTreeMap::new(),
        dir.clone(),
    ));
    app.dispatch(Command::McpAdd).expect("mcp_add");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("template prompt missing")
    };
    assert_eq!(prompt.kind, PromptKind::McpAdd);
    let filesystem = prompt
        .candidates
        .iter()
        .find(|candidate| candidate.starts_with("filesystem — "))
        .cloned()
        .expect("filesystem template");
    prompt.select_candidate(&filesystem);
    app.submit_prompt().expect("template");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("path prompt missing")
    };
    assert_eq!(prompt.kind, PromptKind::McpAddPath);
    assert_eq!(
        std::fs::canonicalize(&prompt.fields[0]).expect("prefilled dir"),
        std::fs::canonicalize(&dir).expect("canonical root")
    );
    app.submit_prompt().expect("add server");
    assert!(app.state.config.mcp.servers.contains_key("filesystem"));
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("trust prompt missing after add")
    };
    assert_eq!(prompt.kind, PromptKind::McpTrust);
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Esc,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_path_prefill_uses_active_file_for_reads_and_root_for_listing() {
    use crate::mcp::{ArgKind, ToolArg};

    let (app, dir) = fixture("x\n");
    let path = ToolArg {
        name: "path".to_string(),
        description: String::new(),
        kind: ArgKind::String,
        required: true,
    };
    assert_eq!(
        std::fs::canonicalize(app.prefill_mcp_arg("read_text_file", &path)).expect("read path"),
        std::fs::canonicalize(dir.join("note.txt")).expect("canonical file")
    );
    assert_eq!(
        std::fs::canonicalize(app.prefill_mcp_arg("list_directory", &path)).expect("dir path"),
        std::fs::canonicalize(&dir).expect("canonical dir")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_denying_trust_does_not_spawn_the_server() {
    use std::collections::BTreeMap;

    let (mut app, dir) = fixture("x\n");
    let config = crate::mcp::McpServerConfig {
        command: "definitely-not-a-real-mcp-server".to_string(),
        ..Default::default()
    };
    app.state
        .config
        .mcp
        .servers
        .insert("blocked".to_string(), config.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("blocked".to_string(), config)]),
        dir.clone(),
    ));
    app.dispatch(Command::Mcp).expect("mcp");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("MCP menu missing")
    };
    prompt.select_candidate("blocked — trust required");
    app.submit_prompt().expect("select");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("trust prompt missing")
    };
    prompt.select_candidate("Cancel");
    app.submit_prompt().expect("cancel trust");
    assert!(!app.mcp.as_ref().expect("mcp").is_running("blocked"));
    assert!(app.state.ui.message.contains("cancelled"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mcp_trust_tools_call_and_result_flow() {
    use crate::input::PromptKind;
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping MCP flow: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let config = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), config.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), config)]),
        dir.clone(),
    ));

    app.dispatch(Command::Mcp).expect("mcp");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("MCP menu missing")
    };
    prompt.select_candidate("mock — trust required");
    app.submit_prompt().expect("select server");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("trust prompt missing")
    };
    assert_eq!(prompt.kind, PromptKind::McpTrust);
    assert!(
        !app.mcp.as_ref().expect("mcp").is_running("mock"),
        "server must not start before trust"
    );
    let trust = prompt
        .candidates
        .iter()
        .find(|candidate| candidate.starts_with("Trust and start"))
        .cloned()
        .expect("trust row");
    prompt.select_candidate(&trust);
    app.submit_prompt().expect("trust");

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if let InputMode::Prompt(prompt) = &app.state.mode
            && prompt.kind == PromptKind::McpTools
            && !prompt.candidates.is_empty()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("tools prompt missing")
    };
    assert_eq!(prompt.kind, PromptKind::McpTools);
    let echo = prompt
        .candidates
        .iter()
        .find(|candidate| candidate.starts_with("echo — "))
        .cloned()
        .expect("echo tool");
    prompt.select_candidate(&echo);
    app.submit_prompt().expect("select tool");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("arguments prompt missing")
    };
    prompt.fields[0] = "hello".to_string();
    prompt.cursor = prompt.fields[0].chars().count();
    app.submit_prompt().expect("arguments");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("confirm prompt missing")
    };
    assert_eq!(prompt.kind, PromptKind::McpConfirm);
    prompt.select_candidate("Cancel");
    app.submit_prompt().expect("cancel call");
    assert!(app.state.ui.message.contains("cancelled"));
    for _ in 0..10 {
        app.pump_mcp();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !app.mcp
            .as_ref()
            .expect("mcp")
            .logs("mock")
            .is_some_and(|logs| logs.iter().any(|line| line.contains("mock call echo"))),
        "cancelled call must not reach the server"
    );

    app.dispatch(Command::Mcp).expect("mcp again");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("MCP menu missing")
    };
    prompt.select_candidate("mock — trusted");
    app.submit_prompt().expect("select trusted server");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("tools prompt missing")
    };
    let echo = prompt
        .candidates
        .iter()
        .find(|candidate| candidate.starts_with("echo — "))
        .cloned()
        .expect("echo tool");
    prompt.select_candidate(&echo);
    app.submit_prompt().expect("select tool again");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("arguments prompt missing")
    };
    prompt.fields[0] = "hello".to_string();
    prompt.cursor = prompt.fields[0].chars().count();
    app.submit_prompt().expect("arguments again");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("confirm prompt missing")
    };
    prompt.select_candidate("Call tool");
    app.submit_prompt().expect("call");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && app.state.mcp_view.is_none() {
        app.pump_mcp();
        std::thread::sleep(Duration::from_millis(10));
    }
    let view = app.state.mcp_view.as_ref().expect("result overlay");
    assert!(
        view.lines.iter().any(|line| line.contains("hello")),
        "{:?}",
        view.lines
    );
    assert_eq!(text(&app), "x\n", "MCP result must not edit the buffer");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ctrl_c_cancels_an_active_prompt() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, dir) = fixture("x\n");
    app.dispatch(Command::FindPrompt).expect("find");
    assert!(app.state.mode.is_prompt());
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.state.mode.is_prompt(), "ctrl+c must close the prompt");
    assert_eq!(text(&app), "x\n", "ctrl+c must not edit the document");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn debug_log_writes_the_resolved_keymap() {
    let dir = std::env::temp_dir().join(format!("i3-keymap-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let config = dir.join("config.toml");
    crate::app::log_keymap(Some(&config), &crate::input::KeyMap::preset(false), false);
    let log = std::fs::read_to_string(dir.join("keymap.log")).expect("log");
    assert!(log.contains("keyboard_enhancement: false"), "{log}");
    assert!(log.contains("Ctrl+Q -> quit"), "{log}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn saving_after_an_external_change_asks_and_can_reload() {
    let (mut app, dir) = fixture("one\n");
    let path = app
        .state
        .active_document()
        .and_then(|document| document.path.clone())
        .expect("path");
    app.dispatch(Command::InsertText("two".to_string()))
        .expect("type");
    std::fs::write(&path, "outside change\n").expect("external write");

    app.dispatch(Command::Save).expect("save");
    let InputMode::Prompt(prompt) = &app.state.mode else {
        panic!("external-change prompt missing")
    };
    assert_eq!(prompt.kind, crate::input::PromptKind::ExternalChange);
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "outside change\n",
        "save must not run before the choice"
    );

    if let InputMode::Prompt(prompt) = &mut app.state.mode {
        prompt.move_selection(1);
    }
    app.submit_prompt().expect("reload");
    assert!(!app.state.mode.is_prompt());
    assert_eq!(text(&app), "outside change\n");
    assert!(!app.state.active_document().expect("doc").dirty);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn overwrite_after_an_external_change_writes_the_buffer() {
    let (mut app, dir) = fixture("one\n");
    let path = app
        .state
        .active_document()
        .and_then(|document| document.path.clone())
        .expect("path");
    app.dispatch(Command::InsertText("two".to_string()))
        .expect("type");
    std::fs::write(&path, "outside\n").expect("external write");

    app.dispatch(Command::Save).expect("save");
    assert!(app.state.mode.is_prompt(), "prompt expected");
    app.submit_prompt().expect("overwrite");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "twoone\n");
    assert!(!app.state.active_document().expect("doc").dirty);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn quick_open_index_tracks_watcher_paths_without_a_rescan() {
    use crate::app::QuickOpenIndex;

    let (mut app, dir) = fixture("x\n");
    let workspace = app.state.workspaces.active().id;
    app.watchers = vec![(
        workspace,
        crate::watch::Watcher::new(&dir, None).expect("watch"),
    )];
    app.quick_open_candidates();

    let root = dir.canonicalize().expect("canonical root");
    let nested = root.join("nested");
    std::fs::create_dir_all(&nested).expect("nested");
    let deep = nested.join("deep.txt");
    std::fs::write(&deep, "x\n").expect("deep");
    app.update_quick_open(std::slice::from_ref(&deep));
    let files = app.quick_open_candidates();
    assert!(files.contains(&"nested/deep.txt".to_string()), "{files:?}");

    std::fs::remove_file(&deep).expect("remove");
    app.update_quick_open(std::slice::from_ref(&deep));
    let files = app.quick_open_candidates();
    assert!(!files.contains(&"nested/deep.txt".to_string()), "{files:?}");

    // Backends that report only the changed directory still reconcile it.
    let root_file = root.join("root.txt");
    std::fs::write(&root_file, "x\n").expect("root file");
    app.update_quick_open(std::slice::from_ref(&root));
    let files = app.quick_open_candidates();
    assert!(files.contains(&"root.txt".to_string()), "{files:?}");
    std::fs::remove_file(&root_file).expect("remove root file");
    app.update_quick_open(std::slice::from_ref(&root));
    let files = app.quick_open_candidates();
    assert!(!files.contains(&"root.txt".to_string()), "{files:?}");

    // Ignored directories never enter the list.
    std::fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    std::fs::create_dir_all(root.join("target")).expect("target");
    let built = root.join("target/out.bin");
    std::fs::write(&built, "x").expect("built");
    app.state.explorer.refresh();
    app.update_quick_open(std::slice::from_ref(&built));
    let files = app.quick_open_candidates();
    assert!(!files.contains(&"target/out.bin".to_string()), "{files:?}");

    // The cache survives an explorer revision change; only events edit it.
    app.quick_open_files = Some(QuickOpenIndex {
        files: vec!["kept.txt".to_string()],
        truncated: false,
    });
    app.state.explorer.rebuild();
    assert_eq!(app.quick_open_candidates(), vec!["kept.txt".to_string()]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn quick_open_scan_reports_truncation() {
    let (app, dir) = fixture("x\n");
    std::fs::write(dir.join("a.txt"), "a\n").expect("a");
    std::fs::write(dir.join("b.txt"), "b\n").expect("b");
    let (files, truncated) = app.scan_quick_open_limit(2);
    assert_eq!(files.len(), 2);
    assert!(truncated);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn recursive_watcher_lists_files_in_unexpanded_directories() {
    use std::time::{Duration, Instant};

    let (mut app, dir) = fixture("x\n");
    let workspace = app.state.workspaces.active().id;
    app.watchers = vec![(
        workspace,
        crate::watch::Watcher::new(&dir, None).expect("watch"),
    )];
    app.quick_open_candidates();

    let nested = dir.canonicalize().expect("canonical").join("nested");
    std::fs::create_dir_all(&nested).expect("nested");
    std::fs::write(nested.join("deep.txt"), "x\n").expect("deep");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut listed = false;
    while Instant::now() < deadline && !listed {
        app.pump_watcher();
        listed = app
            .quick_open_candidates()
            .iter()
            .any(|file| file == "nested/deep.txt");
        if !listed {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(listed, "nested file never reached quick open");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn verify_tool_is_registered_only_when_configured_and_allowed() {
    let (mut app, dir) = fixture("x\n");
    let verify = crate::config::VerifyConfig {
        command: "cargo".to_string(),
        args: vec!["test".to_string()],
        timeout_secs: 120,
        sandbox: false,
    };
    app.state
        .config
        .ai
        .verify
        .insert("test".to_string(), verify);

    let tools = app.ai_tool_definitions();
    let definition = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "native__verify")
        .expect("verify tool");
    assert_eq!(
        definition["function"]["parameters"]["properties"]["name"]["enum"][0],
        "test"
    );

    app.state
        .config
        .ai
        .denied_tools
        .push("native/verify".to_string());
    let tools = app.ai_tool_definitions();
    assert!(
        !tools
            .iter()
            .any(|tool| tool["function"]["name"] == "native__verify")
    );
    let code = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "native__code")
        .expect("code tool");
    assert!(
        !code["function"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("tools.verify"),
        "denied verify must stay out of the code-mode catalog"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn workspace_rules_are_injected_into_the_system_prompt_and_overlay() {
    let (mut app, dir) = fixture("x\n");
    std::fs::write(dir.join("AGENTS.md"), "Use tabs.\nPrefer small diffs.\n").expect("rules");
    std::fs::write(dir.join("MEMORY.md"), "Remember the flaky test.\n").expect("memory");

    let prompt = app.ai_system_prompt();
    assert!(
        prompt.contains("<workspace_rules source=\"AGENTS.md\">"),
        "{prompt}"
    );
    assert!(prompt.contains("Prefer small diffs."), "{prompt}");
    assert!(
        prompt.contains("<workspace_memory source=\"MEMORY.md\">"),
        "{prompt}"
    );
    assert!(prompt.contains("Remember the flaky test."), "{prompt}");

    app.state.ai.conversation.push(serde_json::json!({
        "role": "user",
        "content": "hi",
    }));
    let messages = app.ai_request_messages();
    assert_eq!(messages[0]["role"], "system");
    assert!(
        !messages[0]["content"]
            .as_str()
            .is_some_and(|text| text.contains("Use tabs.")),
        "project text must stay out of the static block"
    );
    assert_eq!(messages[1]["role"], "system");
    assert!(
        messages[1]["content"]
            .as_str()
            .is_some_and(|text| text.contains("Use tabs."))
    );
    let static_prefix = messages[0]["content"].clone();
    std::fs::write(dir.join("AGENTS.md"), "Different rules.\n").expect("rules");
    let changed = app.ai_request_messages();
    assert_eq!(
        changed[0]["content"], static_prefix,
        "editing project rules must not move the static prefix"
    );
    std::fs::write(dir.join("AGENTS.md"), "Use tabs.\nPrefer small diffs.\n").expect("rules");

    app.dispatch(Command::AiRules).expect("rules overlay");
    let view = app.state.rules_view.as_ref().expect("rules view");
    assert!(view.lines.iter().any(|line| line.contains("AGENTS.md")));
    assert!(view.lines.iter().any(|line| line == "Use tabs."));
    assert!(view.lines.iter().any(|line| line.contains("MEMORY.md")));
    assert!(
        view.lines
            .iter()
            .any(|line| line == "Remember the flaky test.")
    );

    app.state.config.ai.workspace_rules = false;
    app.state.config.ai.workspace_memory = false;
    let prompt = app.ai_system_prompt();
    assert!(!prompt.contains("Use tabs."), "{prompt}");
    assert!(!prompt.contains("Remember the flaky test."), "{prompt}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn large_files_open_read_only_and_refuse_edits_and_saves() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("huge.log");
    let file = std::fs::File::create(&path).expect("create");
    file.set_len(17 << 20).expect("size");
    drop(file);

    app.open_document(path.clone()).expect("prompt");
    {
        let InputMode::Prompt(prompt) = &app.state.mode else {
            panic!("large-file prompt missing");
        };
        assert_eq!(prompt.kind, crate::input::PromptKind::LargeFile);
        assert!(prompt.candidates[0].starts_with("Open read-only"));
    }
    app.submit_prompt().expect("open");

    let id = app.state.active_document_id().expect("doc");
    assert!(app.state.documents[&id].read_only);
    assert_eq!(app.state.documents[&id].len_chars(), 17 << 20);
    let before = app.state.documents[&id].len_chars();
    app.dispatch(Command::InsertText("x".to_string()))
        .expect("refused insertion");
    assert_eq!(app.state.documents[&id].len_chars(), before);
    assert!(
        app.state.ui.message.contains("read-only"),
        "{}",
        app.state.ui.message
    );
    let error = app.dispatch(Command::Save).expect_err("save refused");
    assert!(error.to_string().contains("read-only"), "{error}");
    app.dispatch(Command::GoToSymbol).expect("symbols refused");
    assert!(!app.state.mode.is_prompt());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_approval_uses_the_confirmation_keys() {
    let (mut app, dir) = fixture("needle\n");
    app.state.ai.visible = true;
    app.state.ai.focused = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    assert!(app.state.ai.code_run.is_some());
    let yes = crate::input::KeyCombo {
        code: ratatui::crossterm::event::KeyCode::Char('y'),
        mods: ratatui::crossterm::event::KeyModifiers::empty(),
    };
    assert!(app.handle_ai_key(yes));
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    assert!(dir.join("new.txt").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_escape_denies_the_pending_write() {
    let (mut app, dir) = fixture("needle\n");
    app.state.ai.visible = true;
    app.state.ai.focused = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    let escape = crate::input::KeyCombo {
        code: ratatui::crossterm::event::KeyCode::Esc,
        mods: ratatui::crossterm::event::KeyModifiers::empty(),
    };
    assert!(app.handle_ai_key(escape));
    assert!(app.state.ai.code_run.is_none());
    assert!(!dir.join("new.txt").exists());
    std::fs::remove_dir_all(&dir).ok();
}

fn grant_code_write(app: &mut crate::app::App, name: &str) {
    let target = app
        .ai_call_target(&serde_json::json!({"path": name}))
        .expect("target");
    app.state
        .ai
        .session_grants
        .insert(crate::ai::approval::grant_key(
            crate::native::SERVER,
            "write_file",
            Some(target.as_str()),
        ));
}

#[test]
fn code_mode_rollback_reverts_the_last_execution() {
    let (mut app, dir) = fixture("needle\n");
    grant_code_write(&mut app, "one.txt");
    grant_code_write(&mut app, "two.txt");
    run_code(
        &mut app,
        "tools.write_file({path = 'one.txt', content = '1'})\n\
return tools.write_file({path = 'two.txt', content = '2'})",
    )
    .expect("script completes");
    assert!(dir.join("one.txt").exists());
    assert!(dir.join("two.txt").exists());
    assert_eq!(
        app.state
            .ai
            .code_rollback
            .as_ref()
            .expect("rollback record")
            .writes
            .len(),
        2
    );

    app.dispatch(Command::AiCodeRollback).expect("rollback");
    assert!(!dir.join("one.txt").exists());
    assert!(!dir.join("two.txt").exists());
    assert!(app.state.ai.code_rollback.is_none());
    assert!(app.native_undo.is_empty());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("[rollback] 2 write(s) reverted")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_rollback_refuses_after_a_manual_undo() {
    let (mut app, dir) = fixture("needle\n");
    grant_code_write(&mut app, "one.txt");
    grant_code_write(&mut app, "two.txt");
    run_code(
        &mut app,
        "tools.write_file({path = 'one.txt', content = '1'})\n\
return tools.write_file({path = 'two.txt', content = '2'})",
    )
    .expect("script completes");
    app.undo_ai_edit();
    assert!(!dir.join("two.txt").exists());

    app.dispatch(Command::AiCodeRollback).expect("rollback");
    assert!(
        dir.join("one.txt").exists(),
        "refused rollback must not write"
    );
    assert!(app.state.ai.code_rollback.is_some());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("[rollback] refused")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_rollback_covers_writes_before_a_denied_pause() {
    let (mut app, dir) = fixture("needle\n");
    grant_code_write(&mut app, "one.txt");
    start_code(
        &mut app,
        "code",
        "tools.write_file({path = 'one.txt', content = '1'})\n\
return tools.write_file({path = 'two.txt', content = '2'})",
    );
    assert!(app.state.ai.code_run.is_some(), "second write pauses");
    assert!(dir.join("one.txt").exists());
    app.deny_code_pause();
    assert_eq!(
        app.state
            .ai
            .code_rollback
            .as_ref()
            .expect("rollback record")
            .writes
            .len(),
        1
    );

    app.dispatch(Command::AiCodeRollback).expect("rollback");
    assert!(!dir.join("one.txt").exists());
    std::fs::remove_dir_all(&dir).ok();
}

fn cleanup_ai_workspace(app: &crate::app::App, dir: &std::path::Path) {
    if let Some(storage) = crate::config::ai_workspace_dir(&app.state.explorer.root) {
        std::fs::remove_dir_all(storage).ok();
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn code_history_survives_a_restart() {
    let (mut app, dir) = fixture("needle\n");
    app.state.config.ai.persist_history = true;
    start_code(
        &mut app,
        "host",
        "return tools.memory_write({text = 'note'})",
    );
    app.approve_code_pause(None);
    settle_code(&mut app);
    assert_eq!(app.state.ai.code_history.len(), 1);
    assert_eq!(
        app.state.ai.code_history[0].writes, 1,
        "host writes are counted"
    );
    let store = crate::ai::codemode::history_path(&app.state.explorer.root).expect("path");
    assert!(store.is_file(), "history is stored");

    app.state.ai.code_history.clear();
    app.restore_code_history();
    assert_eq!(app.state.ai.code_history.len(), 1);
    assert_eq!(
        app.state.ai.code_history[0].code,
        "return tools.memory_write({text = 'note'})"
    );

    app.reset_ai_for_workspace();
    assert_eq!(
        app.state.ai.code_history.len(),
        1,
        "a workspace reset reloads the stored history"
    );
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn history_off_sessions_do_not_store_code_history() {
    let (mut app, dir) = fixture("needle\n");
    start_code(&mut app, "code", "return 1");
    let store = crate::ai::codemode::history_path(&app.state.explorer.root).expect("path");
    assert!(
        !store.exists(),
        "history-off sessions must not store history"
    );
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_mode_calls_are_audited() {
    let (mut app, dir) = fixture("needle\n");
    let config = dir.join("config.toml");
    app.state.config_path = Some(config.clone());
    let result = run_code(&mut app, "return tools.read_file({path = 'note.txt'})");
    assert!(result.is_ok(), "{result:?}");
    let log = std::fs::read_to_string(config.with_file_name("audit.jsonl")).expect("audit log");
    assert!(log.contains("\"event\":\"code_call\""), "{log}");
    assert!(log.contains("\"tool_call_id\":\"code\""), "{log}");
    assert!(log.contains("\"tool\":\"read_file\""), "{log}");
    assert!(log.contains("\"target\":\"note.txt\""), "{log}");
    assert!(log.contains("\"outcome\":\"ok\""), "{log}");
    assert_eq!(log.matches("\"event\":\"code_call\"").count(), 1, "{log}");
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_history_records_calls_and_time() {
    let (mut app, dir) = fixture("needle\n");
    run_code(
        &mut app,
        "local a = tools.read_file({path = 'note.txt'})\n\
         local b = tools.read_file({path = 'note.txt'})\n\
         return a .. b",
    )
    .expect("run");
    let entry = &app.state.ai.code_history[0];
    assert_eq!(entry.calls, 2);
    assert_eq!(entry.mcp_calls, 0);

    app.dispatch(Command::AiCodeRerun).expect("rerun");
    settle_code(&mut app);
    app.dispatch(Command::AiCodeHistory).expect("history");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("2 call(s) (0 MCP),") && line.contains("ms,")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[code] 2 call(s) (0 MCP),")),
        "{:?}",
        app.state.ai.entries
    );
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn replayed_code_calls_are_audited_once() {
    let (mut app, dir) = fixture("needle\n");
    let config = dir.join("config.toml");
    app.state.config_path = Some(config.clone());
    start_code(
        &mut app,
        "code",
        "local text = tools.read_file({path = 'note.txt'})\n\
         return tools.write_file({path = 'note.txt', content = text .. 'more\\n'})",
    );
    app.approve_code_pause(None);
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    let log = std::fs::read_to_string(config.with_file_name("audit.jsonl")).expect("audit log");
    assert_eq!(
        log.matches("\"tool\":\"read_file\"").count(),
        1,
        "the replayed read is not audited again: {log}"
    );
    assert!(
        log.contains("\"tool\":\"write_file\"") && log.contains("\"outcome\":\"ok\""),
        "{log}"
    );
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_mode_pause_survives_a_reload() {
    let (mut app, dir) = fixture("needle\n");
    app.state.config.ai.persist_history = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    let store = crate::ai::codemode::stored_path(&app.state.explorer.root).expect("store path");
    assert!(store.is_file(), "paused run is stored");

    app.state.ai.code_run = None;
    app.state.ai.conversation = vec![serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "code",
            "type": "function",
            "function": {"name": "native__code", "arguments": "{}"}
        }]
    })];
    let keep = app.restore_code_run();
    assert_eq!(keep.as_deref(), Some("code"));
    assert!(app.state.ai.code_run.is_some());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("Allow native/write_file")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("restored a paused script")),
        "{:?}",
        app.state.ai.entries
    );

    let mut conversation = app.state.ai.conversation.clone();
    crate::app::App::repair_dangling_tool_calls_except(&mut conversation, keep.as_deref());
    assert_eq!(conversation.len(), 1, "the restored call stays open");

    app.approve_code_pause(None);
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    assert!(!store.exists(), "a finished run clears the store");
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).expect("file"),
        "data\n"
    );
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_mode_pause_is_not_stored_without_history() {
    let (mut app, dir) = fixture("needle\n");
    assert!(!app.state.config.ai.persist_history);
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    assert!(app.state.ai.code_run.is_some());
    let store = crate::ai::codemode::stored_path(&app.state.explorer.root).expect("store path");
    assert!(!store.exists(), "history-off sessions must not store runs");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_restore_discards_an_answered_call() {
    let (mut app, dir) = fixture("needle\n");
    app.state.config.ai.persist_history = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    let store = crate::ai::codemode::stored_path(&app.state.explorer.root).expect("store path");
    assert!(store.is_file());

    app.state.ai.code_run = None;
    app.state.ai.conversation = vec![
        serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "code",
                "type": "function",
                "function": {"name": "native__code", "arguments": "{}"}
            }]
        }),
        serde_json::json!({
            "role": "tool",
            "tool_call_id": "code",
            "content": "cancelled",
            "is_error": true
        }),
    ];
    assert_eq!(app.restore_code_run(), None);
    assert!(app.state.ai.code_run.is_none());
    assert!(!store.exists(), "an answered call clears the store");
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_mode_deny_clears_the_store() {
    let (mut app, dir) = fixture("needle\n");
    app.state.config.ai.persist_history = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    let store = crate::ai::codemode::stored_path(&app.state.explorer.root).expect("store path");
    assert!(store.is_file());
    app.deny_code_pause();
    assert!(!store.exists());
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_mode_snippets_are_listed_and_run() {
    let (mut app, dir) = fixture("needle\n");
    let snippets = dir.join(".i3-editor").join("codemode");
    std::fs::create_dir_all(&snippets).expect("snippet dir");
    std::fs::write(
        snippets.join("greet.lua"),
        "-- greet\nreturn function(input) return 'hi ' .. input.name end\n",
    )
    .expect("snippet");
    let tools = app.ai_tool_definitions();
    let code = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "native__code")
        .expect("code tool");
    let description = code["function"]["description"].as_str().unwrap_or_default();
    assert!(description.contains("greet (greet)"), "{description}");
    let output =
        run_code(&mut app, "return codemode.run('greet', {name = 'bob'})").expect("snippet runs");
    assert_eq!(output, "hi bob");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_history_and_rerun() {
    let (mut app, dir) = fixture("needle\n");
    grant_code_write(&mut app, "one.txt");
    run_code(
        &mut app,
        "return tools.write_file({path = 'one.txt', content = '1'})",
    )
    .expect("run");
    assert_eq!(app.state.ai.code_history.len(), 1);
    let entry = &app.state.ai.code_history[0];
    assert_eq!(entry.status, "completed");
    assert_eq!(entry.writes, 1);
    assert_eq!(entry.origin, crate::ai::codemode::Origin::Model);
    let tool_messages = app
        .state
        .ai
        .conversation
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    assert_eq!(tool_messages, 1);

    app.dispatch(Command::AiCodeHistory).expect("history");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[code] #1 completed 1 write(s)")),
        "{:?}",
        app.state.ai.entries
    );

    std::fs::remove_file(dir.join("one.txt")).expect("remove");
    app.dispatch(Command::AiCodeRerun).expect("rerun");
    settle_code(&mut app);
    assert!(dir.join("one.txt").exists(), "rerun recreates the file");
    assert_eq!(app.state.ai.code_history.len(), 2);
    assert_eq!(
        app.state.ai.code_history[0].origin,
        crate::ai::codemode::Origin::User
    );
    let tool_messages = app
        .state
        .ai
        .conversation
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    assert_eq!(tool_messages, 1, "user runs do not answer a model call");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[code] done:")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_user_run_pauses_and_approves_without_the_model() {
    let (mut app, dir) = fixture("needle\n");
    grant_code_write(&mut app, "one.txt");
    run_code(
        &mut app,
        "return tools.write_file({path = 'one.txt', content = '1'})",
    )
    .expect("run");
    app.state.ai.session_grants.clear();
    std::fs::remove_file(dir.join("one.txt")).expect("remove");

    app.dispatch(Command::AiCodeRerun).expect("rerun");
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_some(), "user run pauses");
    assert!(!dir.join("one.txt").exists());
    app.approve_code_pause(None);
    settle_code(&mut app);
    assert!(app.state.ai.code_run.is_none());
    assert!(dir.join("one.txt").exists());
    let tool_messages = app
        .state
        .ai
        .conversation
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    assert_eq!(tool_messages, 1, "approval must not append a model result");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[code] done:")),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_expired_pause_is_discarded() {
    let (mut app, dir) = fixture("needle\n");
    app.state.config.ai.persist_history = true;
    start_code(
        &mut app,
        "code",
        "return tools.write_file({path = 'new.txt', content = 'data\\n'})",
    );
    let store = crate::ai::codemode::stored_path(&app.state.explorer.root).expect("store path");
    assert!(store.is_file());
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(&store)
        .expect("open")
        .set_modified(old)
        .expect("mtime");

    app.state.ai.code_run = None;
    app.state.ai.conversation = vec![serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "code",
            "type": "function",
            "function": {"name": "native__code", "arguments": "{}"}
        }]
    })];
    assert_eq!(app.restore_code_run(), None);
    assert!(app.state.ai.code_run.is_none());
    assert!(!store.exists());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("expired")),
        "{:?}",
        app.state.ai.entries
    );
    cleanup_ai_workspace(&app, &dir);
}

#[test]
fn code_snippet_command_saves_the_last_script() {
    let (mut app, dir) = fixture("needle\n");
    run_code(&mut app, "return 'hi'").expect("run");
    app.dispatch(Command::AiCodeSnippet).expect("prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("snippet prompt missing")
    };
    prompt.set_input("hello");
    app.submit_prompt().expect("save");
    let path = dir.join(".i3-editor").join("codemode").join("hello.lua");
    let source = std::fs::read_to_string(&path).expect("snippet");
    assert!(source.contains("return function(input)"), "{source}");
    assert!(source.contains("return 'hi'"), "{source}");
    let output = run_code(&mut app, "return codemode.run('hello')").expect("snippet runs");
    assert_eq!(output, "hi");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_snippet_command_rejects_unsafe_names() {
    let (mut app, dir) = fixture("needle\n");
    run_code(&mut app, "return 1").expect("run");
    app.dispatch(Command::AiCodeSnippet).expect("prompt");
    let InputMode::Prompt(prompt) = &mut app.state.mode else {
        panic!("snippet prompt missing")
    };
    prompt.set_input("../escape");
    app.submit_prompt().expect("submit");
    assert!(
        !dir.join(".i3-editor").exists(),
        "invalid name must not write"
    );
    assert!(
        app.state.ui.message.contains("snippet name"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_snippet_command_needs_a_recent_script() {
    let (mut app, dir) = fixture("needle\n");
    app.dispatch(Command::AiCodeSnippet).expect("command");
    assert!(!matches!(app.state.mode, InputMode::Prompt(_)));
    assert!(
        app.state.ui.message.contains("no code execution"),
        "{}",
        app.state.ui.message
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_streams_print_lines() {
    let (mut app, dir) = fixture("needle\n");
    start_code(
        &mut app,
        "code",
        "print('first')\nprint('second')\nreturn 'done'",
    );
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert_eq!(
        text.trim(),
        "done",
        "streamed logs are not duplicated in the tool result"
    );
    assert!(
        app.state.ai.entries.iter().any(|line| line == "first"),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state.ai.entries.iter().any(|line| line == "second"),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_cancel_stops_a_running_script() {
    let (mut app, dir) = fixture("needle\n");
    app.state.ai.pending.push_back(code_call(
        "code",
        "for i = 1, 50000000 do end\nreturn 'done'",
    ));
    app.allow_ai_tool();
    app.cancel_ai_turn();
    settle_code(&mut app);
    assert!(app.code_task.is_none());
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|line| line.contains("[cancelled]")),
        "{:?}",
        app.state.ai.entries
    );
    assert_eq!(
        app.state
            .ai
            .code_history
            .first()
            .map(|entry| entry.status.as_str()),
        Some("cancelled")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_only_offers_the_script_tool_alone() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.code_only = true;
    let tools = app.ai_tool_definitions();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert_eq!(names, ["native__code"], "{names:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_only_blocks_a_hidden_native_tool_call() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.code_only = true;
    app.state.ai.pending.push_back(AiToolCall {
        id: "call-hidden".to_string(),
        server: crate::native::SERVER.to_string(),
        tool: "read_file".to_string(),
        capability: "read-only".to_string(),
        arguments: serde_json::json!({"path": "note.txt"}),
    });
    app.allow_ai_tool();
    let (content, is_error) = last_tool_result(&app);
    assert!(is_error);
    assert!(content.contains("blocked by tool policy"), "{content}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ai_code_only_toggles_and_persists() {
    let (mut app, dir) = fixture("x\n");
    let path = dir.join("config.toml");
    app.state.config_path = Some(path.clone());
    app.dispatch(Command::AiCodeOnly).expect("dispatch");
    assert!(app.state.config.ai.code_only);
    let text = std::fs::read_to_string(&path).expect("read config");
    assert!(text.contains("code_only = true"), "{text}");
    app.dispatch(Command::AiCodeOnly).expect("dispatch");
    assert!(!app.state.config.ai.code_only);
    let text = std::fs::read_to_string(&path).expect("read config");
    assert!(text.contains("code_only = false"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_call_mcp_tools_with_approval() {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping sandbox MCP: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    app.mcp_trusted.insert(
        app.mcp
            .as_ref()
            .and_then(|mcp| mcp.config_hash("mock"))
            .expect("hash"),
    );
    app.mcp
        .as_mut()
        .expect("mcp")
        .list_tools("mock")
        .expect("load tools");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if app
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    app.state.ai.pending.push_back(code_call(
        "mcp-read",
        "return tools.mock__read_text_file({path = 'a.txt'})",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert_eq!(text, "a.txt");

    start_code(
        &mut app,
        "mcp-write",
        "return tools.mock__echo({text = 'hi'})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("write MCP call pauses");
    assert_eq!(paused.server, "mock");
    assert_eq!(paused.tool, "echo");
    app.approve_code_pause(None);
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert_eq!(text, "hi");

    app.state.ai.pending.push_back(code_call(
        "mcp-meta",
        "local r = tools.mcp_resources({server = 'mock'})\n\
         local t = tools.mcp_resource_templates({server = 'mock'})\n\
         local p = tools.mcp_prompts({server = 'mock'})\n\
         return r .. '|' .. t .. '|' .. p",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("mock://readme"), "{text}");
    assert!(text.contains("mock://item/{id}"), "{text}");
    assert!(text.contains("review"), "{text}");

    app.state.ai.pending.push_back(code_call(
        "mcp-read-resource",
        "return tools.mcp_resource({server = 'mock', uri = 'mock://readme'})",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("hello resource"), "{text}");

    app.state.ai.pending.push_back(code_call(
        "mcp-join-meta",
        "local r = codemode.join({{tool = 'mcp_resource', arguments = {server = 'mock', uri = 'mock://readme'}}})\n\
         return r[1].ok and r[1].value or r[1].error",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("hello resource"), "{text}");

    let error = run_code(&mut app, "return tools.mcp_resources({server = 'missing'})")
        .expect_err("untrusted server is rejected");
    assert!(error.contains("trust MCP missing"), "{error}");

    app.state.ai.pending.push_back(code_call(
        "mcp-prompt",
        "return tools.mcp_prompt({server = 'mock', name = 'review', arguments = {path = 'a'}})",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("review it"), "{text}");

    app.state.ai.plan_mode = true;
    let error = run_code(&mut app, "return tools.mock__echo({text = 'no'})")
        .expect_err("plan mode blocks MCP writes");
    assert!(error.contains("plan mode"), "{error}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_script_joins_mcp_reads() {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping sandbox MCP join: python3 unavailable");
        return;
    }
    let (mut app, dir) = fixture("x\n");
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mock_mcp.py");
    let mcp = crate::mcp::McpServerConfig {
        command: "python3".to_string(),
        args: vec![script.to_string_lossy().into_owned()],
        cwd: None,
        env: BTreeMap::from([("MOCK_MCP_MODE".to_string(), "normal".to_string())]),
        url: None,
        allow_sampling: false,
        auth_token_env: None,
        headers: BTreeMap::new(),
    };
    app.state
        .config
        .mcp
        .servers
        .insert("mock".to_string(), mcp.clone());
    app.mcp = Some(crate::mcp::McpManager::new(
        BTreeMap::from([("mock".to_string(), mcp)]),
        dir.clone(),
    ));
    app.mcp_trusted.insert(
        app.mcp
            .as_ref()
            .and_then(|mcp| mcp.config_hash("mock"))
            .expect("hash"),
    );
    app.mcp
        .as_mut()
        .expect("mcp")
        .list_tools("mock")
        .expect("load tools");
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        app.pump_mcp();
        if app
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools("mock"))
            .is_some_and(|tools| !tools.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    app.state.ai.pending.push_back(code_call(
        "mcp-join",
        "local r = codemode.join({\
            {tool = 'mock__read_text_file', arguments = {path = 'a.txt'}}, \
            {tool = 'mock__read_text_file', arguments = {path = 'b.txt'}}}\
        )\nreturn r[1].value .. '|' .. r[2].value",
    ));
    app.allow_ai_tool();
    settle_code_mcp(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert_eq!(text, "a.txt|b.txt", "both reads answer in order");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_join_native_and_host_reads() {
    let (mut app, dir) = fixture("hello\n");
    let output = run_code(
        &mut app,
        "local r = codemode.join({\n\
    {tool = 'read_file', arguments = {path = 'note.txt'}},\n\
    {tool = 'todo', arguments = {items = {{text = 'joined'}}}},\n\
})\n\
return tostring(r[1].ok) .. '|' .. tostring(r[1].value:find('hello', 1, true) ~= nil) .. '|' .. r[2].value",
    )
    .expect("join");
    assert_eq!(output, "true|true|todo: 0/1 done");
    assert_eq!(app.state.ai.todo.total(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_read_diagnostics_and_update_the_todo() {
    let (mut app, dir) = fixture("x\n");
    let output = run_code(&mut app, "return tools.lsp_diagnostics({})").expect("diagnostics");
    assert!(output.contains("no diagnostics"), "{output}");
    let output = run_code(
        &mut app,
        "return tools.todo({items = {{text = 'wire host tools'}}})",
    )
    .expect("todo");
    assert!(output.contains("todo: 0/1 done"), "{output}");
    assert_eq!(app.state.ai.todo.total(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_mode_pauses_for_a_host_write() {
    let (mut app, dir) = fixture("x\n");
    start_code(
        &mut app,
        "host",
        "return tools.memory_write({text = 'note'})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("host write is pending");
    assert_eq!(paused.tool, "memory_write");
    assert_eq!(paused.target, "MEMORY.md");
    assert!(!dir.join("MEMORY.md").exists());

    app.approve_code_pause(None);
    settle_code(&mut app);
    assert_eq!(
        std::fs::read_to_string(dir.join("MEMORY.md")).expect("memory file"),
        "note\n"
    );
    assert!(app.native_undo.is_empty(), "host writes carry no file undo");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry == "[write] memory_write MEMORY.md"),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_stage_through_the_host_after_approval() {
    use std::process::Command as Process;

    if Process::new("git").arg("--version").output().is_err() {
        eprintln!("skipping host git stage: git unavailable");
        return;
    }
    let (mut app, dir) = fixture("needle\n");
    let git = |args: &[&str]| {
        let status = Process::new("git")
            .args(args)
            .current_dir(&dir)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);

    start_code(
        &mut app,
        "stage",
        "return tools.git_stage({path = 'note.txt'})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("stage is pending");
    assert_eq!(paused.tool, "git_stage");
    assert_eq!(paused.target, "note.txt");

    app.approve_code_pause(None);
    settle_code(&mut app);
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("staged note.txt"), "{text}");
    let staged = Process::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&dir)
        .output()
        .expect("git diff");
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "note.txt");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_run_a_configured_verify_command() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.verify.insert(
        "test".to_string(),
        crate::config::VerifyConfig {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "echo verified".to_string()],
            timeout_secs: 5,
            sandbox: false,
        },
    );
    let tools = app.ai_tool_definitions();
    let code = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "native__code")
        .expect("code tool");
    let description = code["function"]["description"].as_str().unwrap_or_default();
    assert!(
        description.contains("Configured verification commands for tools.verify"),
        "{description}"
    );
    assert!(description.contains("test"), "{description}");

    start_code(&mut app, "verify", "return tools.verify({name = 'test'})");
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("verify is pending");
    assert_eq!(paused.tool, "verify");
    assert_eq!(paused.capability(), "destructive");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("Allow native/verify")),
        "{:?}",
        app.state.ai.entries
    );
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry.contains("[verify] sh -c echo verified")),
        "{:?}",
        app.state.ai.entries
    );

    app.approve_code_pause(Some((false, false)));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_native_verify();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "code task did not finish");
    assert!(app.native_verify.is_none());
    assert!(app.code_verify_reply.is_none());
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("verify test: passed"), "{text}");
    assert!(text.contains("verified"), "{text}");
    assert!(app.native_undo.is_empty(), "host writes carry no file undo");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry == "[write] verify"),
        "{:?}",
        app.state.ai.entries
    );

    app.state.ai.pending.push_back(code_call(
        "verify-granted",
        "return tools.verify({name = 'test'})",
    ));
    app.allow_ai_tool();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_native_verify();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "granted verify did not finish");
    assert!(
        app.state.ai.code_run.is_none(),
        "a session grant must skip the pause"
    );
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    assert!(text.contains("verify test: passed"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_reject_an_unknown_verify_command() {
    let (mut app, dir) = fixture("x\n");
    app.state.config.ai.verify.insert(
        "test".to_string(),
        crate::config::VerifyConfig {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "echo verified".to_string()],
            timeout_secs: 5,
            sandbox: false,
        },
    );
    let error = run_code(&mut app, "return tools.verify({name = 'missing'})")
        .expect_err("unknown verify command");
    assert!(
        error.contains("unknown verification command name"),
        "{error}"
    );
    assert!(app.state.ai.code_run.is_none());
    assert!(app.native_verify.is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn code_scripts_commit_through_the_host_after_approval() {
    use std::process::Command as Process;

    if Process::new("git").arg("--version").output().is_err() {
        eprintln!("skipping host git commit: git unavailable");
        return;
    }
    let (mut app, dir) = fixture("needle\n");
    let git = |args: &[&str]| {
        let status = Process::new("git")
            .args(args)
            .current_dir(&dir)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    git(&["add", "note.txt"]);

    start_code(
        &mut app,
        "commit",
        "return tools.git_commit({message = 'script commit'})",
    );
    let paused = app
        .state
        .ai
        .code_run
        .as_ref()
        .and_then(|execution| execution.paused.as_ref())
        .expect("commit is pending");
    assert_eq!(paused.tool, "git_commit");

    app.approve_code_pause(None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.code_task.is_some() && std::time::Instant::now() < deadline {
        app.pump_code();
        app.pump_native_git_commit();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.code_task.is_none(), "code task did not finish");
    let (text, error) = last_tool_result(&app);
    assert!(!error, "{text}");
    let log = Process::new("git")
        .args(["log", "--oneline"])
        .current_dir(&dir)
        .output()
        .expect("git log");
    assert!(
        String::from_utf8_lossy(&log.stdout).contains("script commit"),
        "{}",
        String::from_utf8_lossy(&log.stdout)
    );
    assert!(app.native_undo.is_empty(), "host writes carry no file undo");
    assert!(
        app.state
            .ai
            .entries
            .iter()
            .any(|entry| entry == "[write] git_commit"),
        "{:?}",
        app.state.ai.entries
    );
    std::fs::remove_dir_all(&dir).ok();
}
