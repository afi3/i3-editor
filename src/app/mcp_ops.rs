//! MCP menu, trust prompt, tool calls, and result overlay.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::input::{KeyCombo, PromptKind, PromptState};
use crate::mcp::ToolContent;
use crate::state::{HelpView, InputMode};

use super::App;

impl App {
    pub(crate) fn open_mcp(&mut self) {
        let mut prompt = PromptState::new(PromptKind::Mcp);
        self.fill_mcp_servers(&mut prompt);
        self.state.mode = InputMode::Prompt(prompt);
        self.state.help = None;
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.completions = None;
        self.state.hover = None;
        self.dirty = true;
    }

    pub(crate) fn open_mcp_add(&mut self) {
        let mut prompt = PromptState::new(PromptKind::McpAdd);
        prompt.set_candidates(
            MCP_TEMPLATES
                .iter()
                .map(|template| format!("{} — {}", template.id, template.description))
                .collect(),
        );
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn open_mcp_resources(&mut self) {
        let mut prompt = PromptState::new(PromptKind::McpResources);
        self.fill_mcp_servers(&mut prompt);
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn open_mcp_resource_templates(&mut self) {
        let mut prompt = PromptState::new(PromptKind::McpResourceTemplates);
        self.fill_mcp_servers(&mut prompt);
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn open_mcp_prompts(&mut self) {
        let mut prompt = PromptState::new(PromptKind::McpPrompts);
        self.fill_mcp_servers(&mut prompt);
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn submit_mcp_add(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(id) = candidate.split(" — ").next() else {
            return;
        };
        let Some(template) = MCP_TEMPLATES.iter().find(|template| template.id == id) else {
            return;
        };
        if template.needs_path {
            let mut path = PromptState::new(PromptKind::McpAddPath);
            path.mcp_template = Some(template.id.to_string());
            path.set_input(self.state.explorer.root.to_string_lossy());
            self.state.mode = InputMode::Prompt(path);
        } else {
            self.add_mcp_template(template, None);
        }
    }

    pub(crate) fn submit_mcp_add_path(&mut self, prompt: PromptState) {
        let Some(template_id) = prompt.mcp_template.clone() else {
            return;
        };
        let Some(template) = MCP_TEMPLATES
            .iter()
            .find(|template| template.id == template_id)
        else {
            return;
        };
        let raw = prompt.fields.first().cloned().unwrap_or_default();
        let path = if std::path::Path::new(&raw).is_absolute() {
            std::path::PathBuf::from(raw)
        } else {
            self.state.explorer.root.join(raw)
        };
        if !path.is_dir() {
            let mut retry = PromptState::new(PromptKind::McpAddPath);
            retry.mcp_template = Some(template_id);
            retry.set_input(path.to_string_lossy());
            self.state.mode = InputMode::Prompt(retry);
            self.notify(format!("not a directory: {}", path.display()));
            return;
        }
        self.add_mcp_template(template, Some(path));
    }

    fn add_mcp_template(&mut self, template: &McpTemplate, path: Option<std::path::PathBuf>) {
        let mut name = template.id.to_string();
        let mut suffix = 2;
        while self.state.config.mcp.servers.contains_key(&name) {
            name = format!("{}-{suffix}", template.id);
            suffix += 1;
        }
        let mut args: Vec<String> = template.args.iter().map(|arg| (*arg).to_string()).collect();
        if let Some(path) = path {
            args.push(path.to_string_lossy().into_owned());
        }
        let config = crate::mcp::McpServerConfig {
            command: template.command.to_string(),
            args,
            cwd: None,
            env: Default::default(),
            url: None,
            allow_sampling: false,
            auth_token_env: None,
            headers: BTreeMap::new(),
        };
        self.state
            .config
            .mcp
            .servers
            .insert(name.clone(), config.clone());
        if self.persist_mcp_state
            && let Err(error) = crate::config::persist_mcp_server(&name, &config)
        {
            self.notify(format!("MCP {name} added for this session only: {error}"));
        }
        if let Some(manager) = self.mcp.as_mut() {
            manager.restart(
                self.state.config.mcp.servers.clone(),
                self.state.explorer.root.clone(),
            );
        }
        self.mcp_subscriptions.clear();
        self.mcp_resource_view = None;
        self.state.mode = InputMode::Normal;
        self.start_mcp_flow(&name);
    }

    pub(crate) fn handle_mcp_key(&mut self, combo: KeyCombo) -> bool {
        let Some(view) = self.state.mcp_view.as_mut() else {
            return false;
        };
        if super::help::read_only_key(view, combo) {
            self.close_mcp_overlays();
        }
        true
    }

    /// Close the MCP overlays and release the resource subscription they held,
    /// so a server stops pushing updates for a resource nobody is viewing.
    pub(crate) fn close_mcp_overlays(&mut self) {
        self.state.mcp_view = None;
        let Some((server, uri)) = self.mcp_resource_view.take() else {
            return;
        };
        if self
            .mcp_subscriptions
            .remove(&(server.clone(), uri.clone()))
            && let Some(mcp) = self.mcp.as_mut()
        {
            let _ = mcp.unsubscribe_resource(&server, &uri);
        }
    }

    pub(crate) fn start_native_mcp(&mut self, call: &crate::state::AiToolCall) {
        use crate::state::AiWaiting;

        let kind = match call.tool.as_str() {
            "mcp_resources" => super::McpToolKind::Resources,
            "mcp_resource" => super::McpToolKind::Resource,
            "mcp_resource_templates" => super::McpToolKind::ResourceTemplates,
            "mcp_prompts" => super::McpToolKind::Prompts,
            _ => super::McpToolKind::Prompt,
        };
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let Some(server) = call.arguments.get("server").and_then(Value::as_str) else {
            self.fail_native_mcp(call, "server must be a non-empty string".to_string());
            return;
        };
        let server = server.to_string();
        if !self.mcp_trusted(&server) {
            self.fail_native_mcp(
                call,
                format!("trust MCP {server} before using its resources"),
            );
            return;
        }
        let Some(manager) = self.mcp.as_mut() else {
            self.fail_native_mcp(call, "MCP manager is unavailable".to_string());
            return;
        };
        if !manager.names().contains(&server.as_str()) {
            self.fail_native_mcp(call, format!("unknown MCP server {server}"));
            return;
        }
        let target = match kind {
            super::McpToolKind::Resource => {
                let Some(uri) = call.arguments.get("uri").and_then(Value::as_str) else {
                    self.fail_native_mcp(call, "uri must be a non-empty string".to_string());
                    return;
                };
                Some(uri.to_string())
            }
            super::McpToolKind::Prompt => {
                let Some(name) = call.arguments.get("name").and_then(Value::as_str) else {
                    self.fail_native_mcp(call, "name must be a non-empty string".to_string());
                    return;
                };
                Some(name.to_string())
            }
            _ => None,
        };
        self.native_mcp = Some(super::McpToolWait {
            kind,
            server: server.clone(),
            target: target.clone(),
            started: std::time::Instant::now(),
        });
        let sent = match kind {
            super::McpToolKind::Resources => manager.list_resources(&server),
            super::McpToolKind::Resource => {
                manager.read_resource(&server, target.as_deref().unwrap_or_default())
            }
            super::McpToolKind::ResourceTemplates => manager.list_resource_templates(&server),
            super::McpToolKind::Prompts => manager.list_prompts(&server),
            super::McpToolKind::Prompt => manager.get_prompt_with_args(
                &server,
                target.as_deref().unwrap_or_default(),
                call.arguments
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
            ),
        };
        if let Err(error) = sent {
            self.native_mcp = None;
            self.fail_native_mcp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state.ai.entries.push(format!(
            "[mcp] {} {server}{}",
            match kind {
                super::McpToolKind::Resources => "resources",
                super::McpToolKind::Resource => "read",
                super::McpToolKind::ResourceTemplates => "templates",
                super::McpToolKind::Prompts => "prompts",
                super::McpToolKind::Prompt => "prompt",
            },
            target
                .as_deref()
                .map(|target| format!(" {target}"))
                .unwrap_or_default()
        ));
        self.dirty = true;
    }

    fn fail_native_mcp(&mut self, call: &crate::state::AiToolCall, message: String) {
        self.finish_ai_tool(
            &call.id,
            &call.server,
            &call.tool,
            &[crate::mcp::ToolContent::Text(message)],
            true,
        );
    }

    /// Start one MCP resource or prompt request for a sandbox pass and answer
    /// the worker when the server replies, fails, or the request times out.
    pub(crate) fn start_code_mcp_resource(
        &mut self,
        tool: &str,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if self.code_mcp_wait.is_some() || self.native_mcp.is_some() {
            let _ = reply.send(Err("another MCP resource request is running".to_string()));
            return;
        }
        let (kind, server, target) = match self.validate_code_mcp_request(tool, arguments) {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let sent = {
            let manager = self.mcp.as_mut().expect("validated MCP manager");
            match kind {
                super::McpToolKind::Resources => manager.list_resources(&server),
                super::McpToolKind::Resource => {
                    manager.read_resource(&server, target.as_deref().unwrap_or_default())
                }
                super::McpToolKind::ResourceTemplates => manager.list_resource_templates(&server),
                super::McpToolKind::Prompts => manager.list_prompts(&server),
                super::McpToolKind::Prompt => manager.get_prompt_with_args(
                    &server,
                    target.as_deref().unwrap_or_default(),
                    arguments
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({})),
                ),
            }
        };
        if let Err(error) = sent {
            let _ = reply.send(Err(error));
            return;
        }
        self.code_mcp_wait = Some(super::CodeMcpWait {
            kind,
            server,
            target,
            started: std::time::Instant::now(),
            reply,
        });
        self.dirty = true;
    }

    fn validate_code_mcp_request(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<(super::McpToolKind, String, Option<String>), String> {
        let kind = match tool {
            "mcp_resources" => super::McpToolKind::Resources,
            "mcp_resource" => super::McpToolKind::Resource,
            "mcp_resource_templates" => super::McpToolKind::ResourceTemplates,
            "mcp_prompts" => super::McpToolKind::Prompts,
            _ => super::McpToolKind::Prompt,
        };
        let server = arguments
            .get("server")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "server must be a non-empty string".to_string())?
            .to_string();
        if !self.mcp_trusted(&server) {
            return Err(format!("trust MCP {server} before using its resources"));
        }
        let Some(manager) = self.mcp.as_ref() else {
            return Err("MCP manager is unavailable".to_string());
        };
        if !manager.names().contains(&server.as_str()) {
            return Err(format!("unknown MCP server {server}"));
        }
        let target = match kind {
            super::McpToolKind::Resource => Some(
                arguments
                    .get("uri")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| "uri must be a non-empty string".to_string())?
                    .to_string(),
            ),
            super::McpToolKind::Prompt => Some(
                arguments
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| "name must be a non-empty string".to_string())?
                    .to_string(),
            ),
            _ => None,
        };
        Ok((kind, server, target))
    }

    pub(crate) fn finish_code_mcp_event(&mut self, event: &crate::mcp::Event) -> bool {
        let output = {
            let Some(wait) = self.code_mcp_wait.as_ref() else {
                return false;
            };
            match event {
                crate::mcp::Event::Resources { server, resources }
                    if wait.kind == super::McpToolKind::Resources && wait.server == *server =>
                {
                    Some(format_mcp_resources(resources))
                }
                crate::mcp::Event::Resource {
                    server,
                    uri,
                    content,
                    mime_type,
                } if wait.kind == super::McpToolKind::Resource
                    && wait.server == *server
                    && wait.target.as_deref() == Some(uri.as_str()) =>
                {
                    Some(format!("{uri} ({mime_type})\n\n{content}"))
                }
                crate::mcp::Event::ResourceTemplates { server, templates }
                    if wait.kind == super::McpToolKind::ResourceTemplates
                        && wait.server == *server =>
                {
                    Some(format_mcp_templates(templates))
                }
                crate::mcp::Event::Prompts { server, prompts }
                    if wait.kind == super::McpToolKind::Prompts && wait.server == *server =>
                {
                    Some(format_mcp_prompts(prompts))
                }
                crate::mcp::Event::Prompt {
                    server,
                    name,
                    content,
                } if wait.kind == super::McpToolKind::Prompt
                    && wait.server == *server
                    && wait.target.as_deref() == Some(name.as_str()) =>
                {
                    Some(content.clone())
                }
                _ => None,
            }
        };
        let Some(output) = output else {
            return false;
        };
        if let Some(wait) = self.code_mcp_wait.take() {
            let _ = wait.reply.send(Ok(output));
            self.dirty = true;
        }
        true
    }

    pub(crate) fn expire_code_mcp(&mut self) {
        let Some(wait) = self.code_mcp_wait.as_ref() else {
            return;
        };
        if wait.started.elapsed() < std::time::Duration::from_secs(5) {
            return;
        }
        if let Some(wait) = self.code_mcp_wait.take() {
            let _ = wait
                .reply
                .send(Err(format!("MCP request for {} timed out", wait.server)));
            self.dirty = true;
        }
    }

    pub(crate) fn finish_native_mcp_event(&mut self, event: &crate::mcp::Event) -> bool {
        match event {
            crate::mcp::Event::Resources { server, resources } => {
                if !self.mcp_wait_matches(super::McpToolKind::Resources, server, None) {
                    return false;
                }
                self.finish_native_mcp(format_mcp_resources(resources), false);
                true
            }
            crate::mcp::Event::Resource {
                server,
                uri,
                content,
                mime_type,
            } => {
                if !self.mcp_wait_matches(super::McpToolKind::Resource, server, Some(uri.as_str()))
                {
                    return false;
                }
                self.finish_native_mcp(format!("{uri} ({mime_type})\n\n{content}"), false);
                true
            }
            crate::mcp::Event::ResourceTemplates { server, templates } => {
                if !self.mcp_wait_matches(super::McpToolKind::ResourceTemplates, server, None) {
                    return false;
                }
                self.finish_native_mcp(format_mcp_templates(templates), false);
                true
            }
            crate::mcp::Event::Prompts { server, prompts } => {
                if !self.mcp_wait_matches(super::McpToolKind::Prompts, server, None) {
                    return false;
                }
                self.finish_native_mcp(format_mcp_prompts(prompts), false);
                true
            }
            crate::mcp::Event::Prompt {
                server,
                name,
                content,
            } => {
                if !self.mcp_wait_matches(super::McpToolKind::Prompt, server, Some(name.as_str())) {
                    return false;
                }
                self.finish_native_mcp(content.clone(), false);
                true
            }
            crate::mcp::Event::Failure { server, message } => {
                if !self.mcp_wait_matches(super::McpToolKind::Resources, server, None)
                    && !self.mcp_wait_matches(super::McpToolKind::Resource, server, None)
                    && !self.mcp_wait_matches(super::McpToolKind::ResourceTemplates, server, None)
                    && !self.mcp_wait_matches(super::McpToolKind::Prompts, server, None)
                    && !self.mcp_wait_matches(super::McpToolKind::Prompt, server, None)
                {
                    return false;
                }
                self.finish_native_mcp(message.clone(), true);
                true
            }
            _ => false,
        }
    }

    fn mcp_wait_matches(
        &self,
        kind: super::McpToolKind,
        server: &str,
        target: Option<&str>,
    ) -> bool {
        self.native_mcp.as_ref().is_some_and(|wait| {
            wait.kind == kind
                && wait.server == server
                && target.is_none_or(|target| wait.target.as_deref() == Some(target))
        })
    }

    fn finish_native_mcp(&mut self, output: String, is_error: bool) {
        self.native_mcp = None;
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

    pub(crate) fn expire_native_mcp(&mut self) {
        let Some(wait) = self.native_mcp.as_ref() else {
            return;
        };
        if wait.started.elapsed() < std::time::Duration::from_secs(5) {
            return;
        }
        let message = format!("MCP request for {} timed out", wait.server);
        self.finish_native_mcp(message, true);
    }

    pub(crate) fn pump_mcp(&mut self) {
        let Some(manager) = self.mcp.as_mut() else {
            return;
        };
        let events = manager.pump();
        let mut refresh_tools = false;
        for event in events {
            if self.finish_code_mcp_event(&event) {
                continue;
            }
            if self.finish_native_mcp_event(&event) {
                continue;
            }
            refresh_tools |= self.handle_mcp_event(event);
        }
        self.expire_native_mcp();
        self.expire_code_mcp();
        if !refresh_tools {
            return;
        }
        self.dirty = true;
        self.try_start_queued_ai_turn();
        let server = match &self.state.mode {
            InputMode::Prompt(prompt) if prompt.kind == PromptKind::McpTools => {
                prompt.mcp_server.clone()
            }
            _ => None,
        };
        if let Some(server) = server {
            let mut prompt = PromptState::new(PromptKind::McpTools);
            prompt.mcp_server = Some(server.clone());
            self.fill_mcp_tools(&mut prompt);
            self.state.mode = InputMode::Prompt(prompt);
        }
    }

    fn handle_mcp_event(&mut self, event: crate::mcp::Event) -> bool {
        match event {
            crate::mcp::Event::Warning(message) => self.handle_mcp_notice(message),
            crate::mcp::Event::Failure { server, message } => {
                self.fail_code_mcp(&server, &message);
                self.handle_mcp_failure(&server, message)
            }
            crate::mcp::Event::Tools { .. } => return true,
            crate::mcp::Event::ToolResult {
                server,
                tool,
                call_id,
                content,
                is_error,
            } => {
                self.handle_mcp_tool_result(&server, &tool, call_id.as_deref(), &content, is_error)
            }
            event @ (crate::mcp::Event::Resources { .. }
            | crate::mcp::Event::ResourceSubscribed { .. }
            | crate::mcp::Event::ResourceUnsubscribed { .. }
            | crate::mcp::Event::ResourceUpdated { .. }
            | crate::mcp::Event::ResourceListChanged { .. }
            | crate::mcp::Event::Resource { .. }
            | crate::mcp::Event::ResourceTemplates { .. }) => {
                return self.handle_mcp_resource_event(event);
            }
            crate::mcp::Event::Prompts { server, prompts } => {
                self.update_prompt_prompt(&server, &prompts);
            }
            crate::mcp::Event::Prompt {
                server,
                name,
                content,
            } => self.show_mcp_prompt(&server, &name, &content),
            crate::mcp::Event::Sampling { server, id, params } => {
                self.open_mcp_sampling(server, id, params);
            }
            crate::mcp::Event::Log { .. } => {}
        }
        false
    }

    fn handle_mcp_resource_event(&mut self, event: crate::mcp::Event) -> bool {
        match event {
            crate::mcp::Event::Resources { server, resources } => {
                self.update_resource_prompt(&server, &resources);
            }
            crate::mcp::Event::ResourceSubscribed { server, uri } => {
                self.mcp_subscriptions.insert((server.clone(), uri.clone()));
                self.notify(format!("MCP resource subscribed: {uri}"));
            }
            crate::mcp::Event::ResourceUnsubscribed { server, uri } => {
                self.mcp_subscriptions.remove(&(server, uri.clone()));
                self.notify(format!("MCP resource unsubscribed: {uri}"));
            }
            crate::mcp::Event::ResourceUpdated { server, uri } => {
                self.handle_mcp_resource_update(&server, &uri);
            }
            crate::mcp::Event::ResourceListChanged { server } => {
                self.notify(format!("MCP {server}: resource list changed"));
            }
            crate::mcp::Event::Resource {
                server,
                uri,
                content,
                mime_type,
            } => self.show_mcp_resource(&server, &uri, &content, &mime_type),
            crate::mcp::Event::ResourceTemplates { server, templates } => {
                self.show_mcp_resource_templates(&server, &templates);
            }
            _ => return false,
        }
        true
    }

    fn show_mcp_resource_templates(
        &mut self,
        server: &str,
        templates: &[crate::mcp::ResourceTemplate],
    ) {
        let mut lines = vec![format!("MCP resource templates: {server}"), String::new()];
        if templates.is_empty() {
            lines.push("no resource templates".to_string());
        } else {
            for template in templates {
                lines.push(format!(
                    "{} — {}{}",
                    template.uri_template,
                    template.name,
                    if template.description.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", template.description)
                    }
                ));
            }
        }
        lines.push(String::new());
        lines.push("Esc or q closes this overlay".to_string());
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.mcp_view = Some(HelpView { lines, scroll: 0 });
    }

    fn selected_server(prompt: &PromptState) -> Option<String> {
        prompt
            .selected_candidate()
            .and_then(|candidate| candidate.split(" — ").next())
            .filter(|name| !name.is_empty() && *name != "No MCP servers configured")
            .map(str::to_string)
    }

    fn open_mcp_sampling(&mut self, server: String, id: i64, params: Value) {
        if self.sampling_request.is_some() {
            if let Some(manager) = self.mcp.as_mut() {
                let _ = manager.respond_error(&server, id, "another sampling request is active");
            }
            return;
        }
        // A prompt the user is typing in must not be replaced by an unsolicited
        // one; the request is declined instead of silently discarding input.
        if matches!(self.state.mode, InputMode::Prompt(_)) {
            if let Some(manager) = self.mcp.as_mut() {
                let _ = manager.respond_error(&server, id, "the editor is busy with a prompt");
            }
            self.notify(format!(
                "{server}: sampling declined while a prompt is open"
            ));
            return;
        }
        self.sampling_request = Some((server.clone(), id, params.clone()));
        let preview = params
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.first())
            .and_then(|message| message.pointer("/content/text"))
            .and_then(Value::as_str)
            .unwrap_or("(no prompt text)");
        let preview: String = preview.chars().take(100).collect();
        let mut prompt = PromptState::new(PromptKind::McpSampling);
        prompt.mcp_server = Some(server.clone());
        prompt.set_candidates(vec![
            format!("Allow sampling from {server} — {preview}"),
            "Deny".to_string(),
        ]);
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    fn submit_mcp_sampling(&mut self, prompt: PromptState) {
        let allowed = prompt
            .selected_candidate()
            .is_some_and(|candidate| candidate.starts_with("Allow sampling"));
        let Some((server, id, params)) = self.sampling_request.clone() else {
            return;
        };
        if !allowed {
            self.sampling_request = None;
            if let Some(manager) = self.mcp.as_mut() {
                let _ = manager.respond_error(&server, id, "sampling denied by user");
            }
            self.notify("MCP sampling denied");
            return;
        }
        let messages = Self::sampling_messages(&params);
        self.state.mode = InputMode::Normal;
        self.sampling_task = Some(crate::ai::spawn_chat(
            self.state.config.ai.clone(),
            messages,
            Vec::new(),
        ));
        self.notify(format!("sampling request from {server}..."));
    }

    pub(crate) fn pump_sampling(&mut self) {
        let Some(task) = self.sampling_task.as_ref() else {
            return;
        };
        let Some(result) = crate::ai::poll_task(task) else {
            return;
        };
        self.sampling_task = None;
        let Some((server, id, _)) = self.sampling_request.take() else {
            return;
        };
        let Some(manager) = self.mcp.as_mut() else {
            self.notify("MCP manager unavailable after sampling");
            return;
        };
        match result {
            Ok(reply) => {
                if let Some(content) = reply.content {
                    let response = json!({
                        "role": "assistant",
                        "content": {"type": "text", "text": content},
                        "model": self.state.config.ai.model
                    });
                    if let Err(error) = manager.respond(&server, id, response) {
                        self.notify(error);
                    } else {
                        self.notify(format!("sampling response sent to {server}"));
                    }
                } else {
                    let _ = manager.respond_error(&server, id, "sampling response had no text");
                }
            }
            Err(error) => {
                let _ = manager.respond_error(&server, id, &error);
                self.notify(format!("sampling failed: {error}"));
            }
        }
        self.dirty = true;
    }

    /// A notice such as a changed tool list: report it, but keep the turn and
    /// any queued question exactly as they are.
    pub(crate) fn handle_mcp_notice(&mut self, message: String) {
        self.notify(message);
    }

    /// A request or transport on `server` failed. The tool call waiting on that
    /// server must be answered, or the conversation keeps a `tool_call_id` with
    /// no reply and every later request is rejected by the provider.
    pub(crate) fn handle_mcp_failure(&mut self, server: &str, message: String) {
        let message = if message.starts_with(&format!("MCP {server}")) {
            message
        } else {
            format!("MCP {server}: {message}")
        };
        let waiting_matches = self
            .state
            .ai
            .waiting
            .as_ref()
            .is_some_and(|waiting| waiting.server == server);
        if waiting_matches && let Some(waiting) = self.state.ai.waiting.take() {
            super::audit::result(&self.state, &waiting, "error", Some(&message));
            let content = format!("Tool call failed: {message}");
            self.state.ai.conversation.push(serde_json::json!({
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
        let pending: Vec<crate::state::AiToolCall> = self
            .state
            .ai
            .pending
            .iter()
            .filter(|call| call.server == server)
            .cloned()
            .collect();
        let mut closed_pending = false;
        if !pending.is_empty() {
            closed_pending = true;
            self.state.ai.pending.retain(|call| call.server != server);
            for call in pending {
                super::audit::blocked(
                    &self.state,
                    &call.id,
                    &call.server,
                    &call.tool,
                    &call.arguments,
                    &format!("server failed: {message}"),
                );
                let content = format!("Tool call not run: {message}");
                self.state.ai.conversation.push(serde_json::json!({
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
        if waiting_matches || closed_pending {
            self.state.ai.busy = false;
            self.state.ai.entries.push(format!("[error] {message}"));
        }
        // The question was queued because a tool list was loading. A failure can
        // be the last event that server ever sends, so start the question now if
        // nothing is pending any more; otherwise the next Tools event resumes it.
        if self.state.ai.queued_question.is_some() {
            self.try_start_queued_ai_turn();
        }
        self.notify(message);
    }

    fn handle_mcp_tool_result(
        &mut self,
        server: &str,
        tool: &str,
        call_id: Option<&str>,
        content: &[ToolContent],
        is_error: bool,
    ) {
        if let Some(call_id) = call_id
            && self.answer_code_mcp(call_id, content, is_error)
        {
            return;
        }
        let matches_waiting = call_id.is_some_and(|call_id| {
            self.state
                .ai
                .waiting
                .as_ref()
                .is_some_and(|waiting| waiting.id == call_id)
        });
        if let Some(call_id) = call_id.filter(|_| matches_waiting) {
            self.finish_ai_tool(call_id, server, tool, content, is_error);
        } else {
            self.show_mcp_result(server, tool, content, is_error);
        }
    }

    fn update_resource_prompt(&mut self, server: &str, resources: &[crate::mcp::Resource]) {
        if let InputMode::Prompt(prompt) = &mut self.state.mode
            && prompt.kind == PromptKind::McpResourceList
            && prompt.mcp_server.as_deref() == Some(server)
        {
            prompt.set_candidates(
                resources
                    .iter()
                    .map(|resource| format!("{} — {}", resource.uri, resource.description))
                    .collect(),
            );
        }
    }

    fn update_prompt_prompt(&mut self, server: &str, prompts: &[crate::mcp::Prompt]) {
        if let InputMode::Prompt(prompt) = &mut self.state.mode
            && prompt.kind == PromptKind::McpPromptList
            && prompt.mcp_server.as_deref() == Some(server)
        {
            prompt.set_candidates(
                prompts
                    .iter()
                    .map(|prompt| format!("{} — {}", prompt.name, prompt.description))
                    .collect(),
            );
        }
    }

    fn handle_mcp_resource_update(&mut self, server: &str, uri: &str) {
        if self
            .mcp_resource_view
            .as_ref()
            .is_some_and(|(shown_server, shown_uri)| shown_server == server && shown_uri == uri)
        {
            if let Some(mcp) = self.mcp.as_mut() {
                let _ = mcp.read_resource(server, uri);
            }
        } else {
            self.notify(format!("MCP resource updated: {uri}"));
        }
    }

    fn show_mcp_resource(&mut self, server: &str, uri: &str, content: &str, mime_type: &str) {
        self.mcp_resource_view = Some((server.to_string(), uri.to_string()));
        if !self
            .mcp_subscriptions
            .contains(&(server.to_string(), uri.to_string()))
            && self
                .mcp
                .as_ref()
                .is_some_and(|mcp| mcp.supports_resource_subscriptions(server))
            && let Some(mcp) = self.mcp.as_mut()
        {
            let _ = mcp.subscribe_resource(server, uri);
        }
        let lines = vec![
            format!("Resource: {uri}"),
            format!("Server: {server}"),
            format!("Type: {mime_type}"),
            String::new(),
            content.to_string(),
            String::new(),
            "Esc or q closes this overlay".to_string(),
        ];
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.mcp_view = Some(HelpView { lines, scroll: 0 });
    }

    fn show_mcp_prompt(&mut self, server: &str, name: &str, content: &str) {
        let lines = vec![
            format!("Prompt: {name}"),
            format!("Server: {server}"),
            String::new(),
            content.to_string(),
            String::new(),
            "Esc or q closes this overlay".to_string(),
        ];
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.mcp_view = Some(HelpView { lines, scroll: 0 });
    }

    fn sampling_messages(params: &Value) -> Vec<Value> {
        let mut messages = Vec::new();
        if let Some(system) = params.get("systemPrompt").and_then(Value::as_str)
            && !system.is_empty()
        {
            messages.push(json!({"role": "system", "content": system}));
        }
        if let Some(items) = params.get("messages").and_then(Value::as_array) {
            for item in items {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                let content = item
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                messages.push(json!({"role": role, "content": content}));
            }
        }
        messages
    }

    fn fill_mcp_servers(&self, prompt: &mut PromptState) {
        let mut candidates = Vec::new();
        for name in self.state.config.mcp.servers.keys() {
            let status = if self.mcp_trusted(name) {
                "trusted"
            } else {
                "trust required"
            };
            candidates.push(format!("{name} — {status}"));
        }
        if candidates.is_empty() {
            candidates.push("No MCP servers configured".to_string());
        }
        prompt.set_candidates(candidates);
    }

    fn fill_mcp_tools(&self, prompt: &mut PromptState) {
        let server = prompt.mcp_server.clone().unwrap_or_default();
        let candidates = self
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools(&server))
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| format!("{} — {}", tool.name, tool.description))
                    .collect()
            })
            .unwrap_or_default();
        prompt.set_candidates(candidates);
    }

    pub(crate) fn mcp_trusted(&self, server: &str) -> bool {
        self.mcp
            .as_ref()
            .and_then(|mcp| mcp.config_hash(server))
            .is_some_and(|hash| self.mcp_trusted.contains(&hash))
    }

    pub(crate) fn submit_mcp_prompt(&mut self, prompt: PromptState) {
        match prompt.kind {
            PromptKind::Mcp
            | PromptKind::McpTrust
            | PromptKind::McpTools
            | PromptKind::McpArgs
            | PromptKind::McpConfirm
            | PromptKind::McpAdd
            | PromptKind::McpAddPath => self.submit_mcp_core(prompt),
            PromptKind::McpResources
            | PromptKind::McpResourceTemplates
            | PromptKind::McpResourceList
            | PromptKind::McpPrompts
            | PromptKind::McpPromptList
            | PromptKind::McpPromptArgs => self.submit_mcp_resource_prompt(prompt),
            PromptKind::McpSampling => self.submit_mcp_sampling(prompt),
            _ => {}
        }
    }

    fn submit_mcp_core(&mut self, prompt: PromptState) {
        match prompt.kind {
            PromptKind::Mcp => self.submit_mcp_server(prompt),
            PromptKind::McpTrust => self.submit_mcp_trust(prompt),
            PromptKind::McpTools => self.submit_mcp_tools(prompt),
            PromptKind::McpArgs => self.submit_mcp_args(prompt),
            PromptKind::McpConfirm => self.submit_mcp_confirm(prompt),
            PromptKind::McpAdd => self.submit_mcp_add(prompt),
            PromptKind::McpAddPath => self.submit_mcp_add_path(prompt),
            _ => {}
        }
    }

    fn submit_mcp_resource_prompt(&mut self, prompt: PromptState) {
        match prompt.kind {
            PromptKind::McpResources => self.submit_mcp_resources(prompt),
            PromptKind::McpResourceTemplates => self.submit_mcp_resource_templates(prompt),
            PromptKind::McpResourceList => self.submit_mcp_resource_list(prompt),
            PromptKind::McpPrompts => self.submit_mcp_prompts(prompt),
            PromptKind::McpPromptList => self.submit_mcp_prompt_list(prompt),
            PromptKind::McpPromptArgs => self.submit_mcp_prompt_args(prompt),
            _ => {}
        }
    }

    pub(crate) fn submit_mcp_resources(&mut self, prompt: PromptState) {
        let Some(server) = Self::selected_server(&prompt) else {
            return;
        };
        if !self.mcp_trusted(&server) {
            self.notify(format!("trust MCP {server} before listing resources"));
            return;
        }
        if let Some(manager) = self.mcp.as_mut()
            && let Err(error) = manager.list_resources(&server)
        {
            self.notify(error);
            return;
        }
        let mut list = PromptState::new(PromptKind::McpResourceList);
        list.mcp_server = Some(server);
        self.state.mode = InputMode::Prompt(list);
    }

    pub(crate) fn submit_mcp_resource_templates(&mut self, prompt: PromptState) {
        let Some(server) = Self::selected_server(&prompt) else {
            return;
        };
        if !self.mcp_trusted(&server) {
            self.notify(format!(
                "trust MCP {server} before listing resource templates"
            ));
            return;
        }
        self.state.mode = InputMode::Normal;
        if let Some(manager) = self.mcp.as_mut()
            && let Err(error) = manager.list_resource_templates(&server)
        {
            self.notify(error);
        }
    }

    pub(crate) fn submit_mcp_resource_list(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(uri) = candidate
            .split(" — ")
            .next()
            .filter(|uri| !uri.is_empty())
            .map(str::to_string)
        else {
            return;
        };
        let Some(server) = prompt.mcp_server else {
            return;
        };
        if let Some(manager) = self.mcp.as_mut()
            && let Err(error) = manager.read_resource(&server, &uri)
        {
            self.notify(error);
        } else {
            self.notify(format!("reading {uri}"));
        }
    }

    pub(crate) fn submit_mcp_prompts(&mut self, prompt: PromptState) {
        let Some(server) = Self::selected_server(&prompt) else {
            return;
        };
        if !self.mcp_trusted(&server) {
            self.notify(format!("trust MCP {server} before listing prompts"));
            return;
        }
        if let Some(manager) = self.mcp.as_mut()
            && let Err(error) = manager.list_prompts(&server)
        {
            self.notify(error);
            return;
        }
        let mut list = PromptState::new(PromptKind::McpPromptList);
        list.mcp_server = Some(server);
        self.state.mode = InputMode::Prompt(list);
    }

    pub(crate) fn submit_mcp_prompt_list(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(name) = candidate
            .split(" — ")
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
        else {
            return;
        };
        let Some(server) = prompt.mcp_server else {
            return;
        };
        let args = self
            .mcp
            .as_ref()
            .and_then(|manager| manager.prompts(&server))
            .and_then(|prompts| prompts.iter().find(|prompt| prompt.name == name))
            .map(|prompt| prompt.arguments.clone())
            .unwrap_or_default();
        if args.is_empty() {
            if let Some(manager) = self.mcp.as_mut()
                && let Err(error) = manager.get_prompt(&server, &name)
            {
                self.notify(error);
            } else {
                self.notify(format!("loading prompt {name}"));
            }
            return;
        }
        let mut form = PromptState::new(PromptKind::McpPromptArgs);
        form.mcp_server = Some(server);
        form.mcp_tool = Some(name);
        form.mcp_prompt_args = args.clone();
        form.fields = vec![String::new(); args.len()];
        self.state.mode = InputMode::Prompt(form);
    }

    pub(crate) fn submit_mcp_prompt_args(&mut self, prompt: PromptState) {
        let Some(server) = prompt.mcp_server else {
            return;
        };
        let Some(name) = prompt.mcp_tool else {
            return;
        };
        let mut arguments = serde_json::Map::new();
        for (index, arg) in prompt.mcp_prompt_args.iter().enumerate() {
            arguments.insert(
                arg.clone(),
                Value::String(prompt.fields.get(index).cloned().unwrap_or_default()),
            );
        }
        self.state.mode = InputMode::Normal;
        if let Some(manager) = self.mcp.as_mut()
            && let Err(error) =
                manager.get_prompt_with_args(&server, &name, Value::Object(arguments))
        {
            self.notify(error);
        } else {
            self.notify(format!("loading prompt {name}"));
        }
    }

    pub(crate) fn submit_mcp_server(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(name) = candidate
            .split(" — ")
            .next()
            .filter(|name| !name.is_empty())
        else {
            return;
        };
        self.start_mcp_flow(name);
    }

    pub(crate) fn submit_mcp_trust(&mut self, prompt: PromptState) {
        let trusted = prompt
            .selected_candidate()
            .is_some_and(|candidate| candidate.starts_with("Trust and start"));
        let Some(server) = prompt.mcp_server else {
            return;
        };
        if !trusted {
            self.notify("MCP server start cancelled");
            return;
        }
        let Some(hash) = self.mcp.as_ref().and_then(|mcp| mcp.config_hash(&server)) else {
            self.notify(format!("MCP {server}: configuration disappeared"));
            return;
        };
        self.mcp_trusted.insert(hash);
        if let Err(error) = crate::config::save_mcp_trust(&self.mcp_trusted) {
            self.notify(format!(
                "MCP trust applied for this session, not saved: {error}"
            ));
        }
        self.launch_mcp(&server);
    }

    pub(crate) fn submit_mcp_tools(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(tool) = candidate
            .split(" — ")
            .next()
            .filter(|tool| !tool.is_empty())
        else {
            return;
        };
        let tool = tool.to_string();
        let Some(server) = prompt.mcp_server else {
            return;
        };
        if tool == "logs" {
            self.show_mcp_logs(&server);
            return;
        }
        self.record_mcp_recent(&server, &tool);
        let Some(tool_def) = self
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.tools(&server))
            .and_then(|tools| tools.iter().find(|candidate| candidate.name == tool))
            .cloned()
        else {
            self.notify(format!("MCP {server}: tool {tool} disappeared"));
            return;
        };
        let fields = tool_def.arguments();
        let values: Vec<String> = fields
            .iter()
            .map(|field| self.prefill_mcp_arg(&tool_def.name, field))
            .collect();
        let mut args = PromptState::new(PromptKind::McpArgs);
        args.mcp_server = Some(server);
        args.mcp_tool = Some(tool);
        args.mcp_fields = fields;
        args.fields = values;
        self.state.mode = InputMode::Prompt(args);
    }

    pub(crate) fn submit_mcp_args(&mut self, prompt: PromptState) {
        let Some(server) = prompt.mcp_server.clone() else {
            return;
        };
        let Some(tool) = prompt.mcp_tool.clone() else {
            return;
        };
        let value = match build_mcp_arguments(
            &prompt.mcp_fields,
            &prompt.fields,
            &self.state.explorer.root,
        ) {
            Ok(value) => value,
            Err(error) => {
                self.notify(error);
                let mut retry = PromptState::new(PromptKind::McpArgs);
                retry.mcp_server = Some(server);
                retry.mcp_tool = Some(tool);
                retry.mcp_fields = prompt.mcp_fields;
                retry.fields = prompt.fields;
                self.state.mode = InputMode::Prompt(retry);
                return;
            }
        };
        let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
        let mut confirm = PromptState::new(PromptKind::McpConfirm);
        confirm.mcp_server = Some(server);
        confirm.mcp_tool = Some(tool);
        confirm.mcp_arguments = Some(text);
        confirm.set_candidates(vec!["Call tool".to_string(), "Cancel".to_string()]);
        self.state.mode = InputMode::Prompt(confirm);
    }

    pub(crate) fn submit_mcp_confirm(&mut self, prompt: PromptState) {
        if prompt.selected_candidate() != Some("Call tool") {
            self.notify("MCP tool call cancelled");
            return;
        }
        let (Some(server), Some(tool)) = (prompt.mcp_server, prompt.mcp_tool) else {
            return;
        };
        let text = prompt.mcp_arguments.clone().unwrap_or_default();
        let Ok(arguments) = serde_json::from_str::<Value>(&text) else {
            self.notify("invalid JSON arguments");
            return;
        };
        let Some(manager) = self.mcp.as_mut() else {
            self.notify("MCP manager unavailable");
            return;
        };
        if let Err(error) = manager.call_tool(&server, &tool, arguments) {
            self.notify(error);
        } else {
            self.notify(format!("calling {server}/{tool}"));
        }
    }

    fn record_mcp_recent(&mut self, server: &str, tool: &str) {
        let entry = self.mcp_recent.entry(server.to_string()).or_default();
        entry.retain(|name| name != tool);
        entry.insert(0, tool.to_string());
        entry.truncate(6);
        if self.persist_mcp_state
            && let Err(error) = crate::config::save_mcp_recent(&self.mcp_recent)
        {
            self.notify(format!("MCP recent tools not saved: {error}"));
        }
        self.dirty = true;
    }

    pub(crate) fn prefill_mcp_arg(&self, tool: &str, arg: &crate::mcp::ToolArg) -> String {
        use crate::mcp::ArgKind;
        if matches!(arg.kind, ArgKind::String)
            && (arg.name == "path" || arg.name.ends_with("_path") || arg.name == "file")
        {
            let root = &self.state.explorer.root;
            let active = self
                .state
                .active_document()
                .and_then(|document| document.path.clone());
            let path = if tool.starts_with("read") || tool.contains("info") {
                active.unwrap_or_else(|| root.clone())
            } else {
                root.clone()
            };
            return path.to_string_lossy().into_owned();
        }
        match &arg.kind {
            ArgKind::Enum(values) => values.first().cloned().unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn start_mcp_flow(&mut self, server: &str) {
        let Some(hash) = self.mcp.as_ref().and_then(|mcp| mcp.config_hash(server)) else {
            self.notify(format!("MCP {server}: configuration disappeared"));
            return;
        };
        if self.mcp_trusted.contains(&hash) {
            self.launch_mcp(server);
            return;
        }
        let Some(config) = self.state.config.mcp.servers.get(server) else {
            return;
        };
        let mut command = config.command.clone();
        if !config.args.is_empty() {
            command.push(' ');
            command.push_str(&config.args.join(" "));
        }
        let mut prompt = PromptState::new(PromptKind::McpTrust);
        prompt.mcp_server = Some(server.to_string());
        prompt.set_candidates(vec![
            format!("Trust and start — {command}"),
            "Cancel".to_string(),
        ]);
        self.state.mode = InputMode::Prompt(prompt);
    }

    fn launch_mcp(&mut self, server: &str) {
        let Some(manager) = self.mcp.as_mut() else {
            self.notify("MCP manager unavailable");
            return;
        };
        if let Err(error) = manager.list_tools(server) {
            self.notify(error);
            return;
        }
        let mut prompt = PromptState::new(PromptKind::McpTools);
        prompt.mcp_server = Some(server.to_string());
        self.fill_mcp_tools(&mut prompt);
        self.state.mode = InputMode::Prompt(prompt);
        self.notify(format!("starting MCP {server}"));
    }

    fn show_mcp_logs(&mut self, server: &str) {
        let lines = self
            .mcp
            .as_ref()
            .and_then(|mcp| mcp.logs(server))
            .filter(|logs| !logs.is_empty())
            .map(|logs| {
                let mut lines = vec![format!("MCP logs: {server}"), String::new()];
                lines.extend(logs.iter().cloned());
                lines.push(String::new());
                lines.push("Esc or q closes this overlay".to_string());
                lines
            })
            .unwrap_or_else(|| vec![format!("MCP logs: {server}"), "no logs".to_string()]);
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.mcp_view = Some(HelpView { lines, scroll: 0 });
        self.state.completions = None;
        self.state.hover = None;
    }

    fn show_mcp_result(
        &mut self,
        server: &str,
        tool: &str,
        content: &[ToolContent],
        is_error: bool,
    ) {
        let mut lines = vec![
            "Esc or q closes this overlay".to_string(),
            format!("MCP result: {server}/{tool}"),
        ];
        if is_error {
            lines.push("isError: true".to_string());
        }
        lines.push(String::new());
        for item in content {
            match item {
                ToolContent::Text(text) => lines.extend(text.lines().map(str::to_string)),
                ToolContent::Image { mime_type, data } => {
                    lines.push(format!(
                        "[image {}; {} base64 bytes]",
                        mime_type,
                        data.len()
                    ));
                }
                ToolContent::Other(value) => {
                    lines.push(
                        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
                    );
                }
            }
        }
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.mcp_view = Some(HelpView { lines, scroll: 0 });
        self.state.completions = None;
        self.state.hover = None;
    }
}

fn build_mcp_arguments(
    fields: &[crate::mcp::ToolArg],
    values: &[String],
    root: &std::path::Path,
) -> Result<Value, String> {
    use crate::mcp::ArgKind;
    let mut object = serde_json::Map::new();
    for (field, raw) in fields.iter().zip(values.iter()) {
        let raw = raw.trim();
        if raw.is_empty() {
            if field.required {
                return Err(format!("{} is required", field.name));
            }
            continue;
        }
        let value = match &field.kind {
            ArgKind::String | ArgKind::Enum(_) => {
                if (field.name == "path" || field.name.ends_with("_path") || field.name == "file")
                    && !std::path::Path::new(raw).is_absolute()
                {
                    Value::String(root.join(raw).to_string_lossy().into_owned())
                } else {
                    Value::String(raw.to_string())
                }
            }
            ArgKind::Integer => raw
                .parse::<i64>()
                .map(Value::from)
                .map_err(|_| format!("{} must be an integer", field.name))?,
            ArgKind::Number => raw
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| format!("{} must be a number", field.name))?,
            ArgKind::Boolean => match raw.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Value::Bool(true),
                "false" | "0" | "no" => Value::Bool(false),
                _ => return Err(format!("{} must be true or false", field.name)),
            },
            ArgKind::Json => serde_json::from_str(raw)
                .map_err(|error| format!("{} must be valid JSON: {error}", field.name))?,
        };
        object.insert(field.name.clone(), value);
    }
    Ok(Value::Object(object))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{ArgKind, ToolArg};

    #[test]
    fn schema_arguments_build_typed_json_and_resolve_paths() {
        let fields = vec![
            ToolArg {
                name: "path".to_string(),
                description: String::new(),
                kind: ArgKind::String,
                required: true,
            },
            ToolArg {
                name: "line".to_string(),
                description: String::new(),
                kind: ArgKind::Integer,
                required: false,
            },
        ];
        let value = build_mcp_arguments(
            &fields,
            &["src/main.rs".to_string(), "42".to_string()],
            std::path::Path::new("/tmp/project"),
        )
        .expect("arguments");
        assert_eq!(value["path"], "/tmp/project/src/main.rs");
        assert_eq!(value["line"], 42);
        assert!(
            build_mcp_arguments(&fields, &["".to_string()], std::path::Path::new("/tmp")).is_err()
        );
    }
}

#[derive(Clone, Copy)]
struct McpTemplate {
    id: &'static str,
    description: &'static str,
    command: &'static str,
    args: &'static [&'static str],
    needs_path: bool,
}

const MCP_TEMPLATES: &[McpTemplate] = &[
    McpTemplate {
        id: "filesystem",
        description: "read and list files under one directory",
        command: "npx",
        args: &["-y", "@modelcontextprotocol/server-filesystem"],
        needs_path: true,
    },
    McpTemplate {
        id: "everything",
        description: "protocol demo server",
        command: "npx",
        args: &["-y", "@modelcontextprotocol/server-everything"],
        needs_path: false,
    },
];

pub(crate) fn format_mcp_resources(resources: &[crate::mcp::Resource]) -> String {
    if resources.is_empty() {
        return "no resources".to_string();
    }
    resources
        .iter()
        .take(100)
        .map(|resource| {
            format!(
                "{} — {} ({})",
                resource.uri, resource.name, resource.mime_type
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn format_mcp_prompts(prompts: &[crate::mcp::Prompt]) -> String {
    if prompts.is_empty() {
        return "no prompts".to_string();
    }
    prompts
        .iter()
        .take(100)
        .map(|prompt| {
            let arguments = if prompt.arguments.is_empty() {
                String::new()
            } else {
                format!(" [args: {}]", prompt.arguments.join(", "))
            };
            format!("{} — {}{arguments}", prompt.name, prompt.description)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn format_mcp_templates(templates: &[crate::mcp::ResourceTemplate]) -> String {
    if templates.is_empty() {
        return "no resource templates".to_string();
    }
    templates
        .iter()
        .take(100)
        .map(|template| {
            format!(
                "{} — {} ({})",
                template.uri_template, template.name, template.mime_type
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
