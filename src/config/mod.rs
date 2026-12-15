//! Configuration: TOML at `~/.config/i3-editor/config.toml`, with defaults for
//! every missing section.
//!
//! A broken section is replaced by its default and reported, so a typo never
//! prevents the editor from starting.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct AppConfig {
    pub editor: EditorConfig,
    pub explorer: ExplorerConfig,
    pub appearance: AppearanceConfig,
    pub terminal: TerminalConfig,
    pub keys: KeysConfig,
    pub lsp: LspConfig,
    pub mcp: McpConfig,
    pub ai: AiConfig,
    pub git: GitConfig,
    pub lua: LuaConfig,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct LuaConfig {
    pub enabled: bool,
    /// Load Lua's io library and expose `fs.write_file`.
    pub allow_file: bool,
    /// Load Lua's os library and expose `process.run`.
    pub allow_process: bool,
    /// Per-callback instruction-time budget in milliseconds.
    pub time_budget_ms: u64,
}

impl Default for LuaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_file: false,
            allow_process: false,
            time_budget_ms: 100,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct GitConfig {
    /// Git executable used for every command.
    pub binary: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            binary: "git".to_string(),
        }
    }
}

/// Language servers, keyed by a short name (`rust`, `python`, ...). The key is
/// also the default language match when `extensions` is empty.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct LspConfig {
    #[serde(flatten)]
    pub servers: BTreeMap<String, LspServerConfig>,
}

/// Match a configured filename against an exact name or a simple `*` prefix/suffix
/// pattern (`Dockerfile.*`, `*.Dockerfile`).
pub fn filename_matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    if let Some(prefix) = pattern.strip_suffix('*') {
        return name.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return name.ends_with(suffix);
    }
    pattern == name
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct LspServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// File extensions that select this server; empty uses the table key.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Exact file names for servers such as Dockerfile.
    #[serde(default)]
    pub filenames: Vec<String>,
}

/// MCP servers share the same installer/config shape as language servers.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct McpConfig {
    #[serde(flatten)]
    pub servers: BTreeMap<String, crate::mcp::McpServerConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct VerifyConfig {
    /// Executable to run; never passed through a shell.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_verify_timeout")]
    pub timeout_secs: u64,
    /// Run under the platform sandbox: no network, writes only in workspace/tmp.
    #[serde(default)]
    pub sandbox: bool,
}

fn default_verify_timeout() -> u64 {
    120
}

impl Default for VerifyConfig {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            timeout_secs: default_verify_timeout(),
            sandbox: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AiConfig {
    /// API root, without the dialect's path suffix.
    pub base_url: String,
    pub model: String,
    /// `openai` for `/chat/completions`, `responses` for `/responses`, or
    /// `anthropic` for `/messages`.
    pub api_format: String,
    /// Anthropic requires `max_tokens`; ignored by the OpenAI dialect.
    pub max_output_tokens: usize,
    /// Environment variable holding the API key; empty means unauthenticated.
    pub api_key_env: String,
    /// Optional direct key for local configs; prefer `api_key_env`.
    pub api_key: String,
    pub timeout_secs: u64,
    /// Maximum estimated prompt tokens sent to the provider.
    pub max_context_tokens: usize,
    /// Maximum characters kept from one MCP tool result.
    pub max_tool_output_chars: usize,
    /// Maximum prior user turns retained in the request.
    pub max_history_turns: usize,
    /// Attach matching indexed files to a prompt automatically.
    pub auto_context: bool,
    /// Maximum files attached by auto context.
    pub auto_context_files: usize,
    /// Maximum characters attached by auto context across all files.
    pub auto_context_chars: usize,
    /// Inject the workspace's AGENTS.md or CLAUDE.md into the system prompt.
    pub workspace_rules: bool,
    /// Summarize dropped turns before a request when history overflows.
    pub compact_history: bool,
    /// Run a summary automatically after a turn when context is near the cap.
    pub idle_compact: bool,
    /// Named provider used for compaction summaries; empty uses the active one.
    pub compaction_provider: String,
    /// Named provider used for native/task subagents; empty uses the active one.
    pub subagent_provider: String,
    /// Named provider used when a request contains image parts.
    pub vision_provider: String,
    /// Inject the workspace's MEMORY.md into the system prompt.
    pub workspace_memory: bool,
    /// Named verification commands the model may run by name.
    pub verify: BTreeMap<String, VerifyConfig>,
    /// Run a configured verification command after a successful native edit.
    pub verify_after_edit: bool,
    /// Name in `verify` to run; empty disables the automatic pass.
    pub verify_after_edit_command: String,
    /// Feed the semantic index into prompts when you ask a question.
    pub semantic_memory: bool,
    /// Chunks retrieved per prompt.
    pub semantic_top_k: usize,
    /// Characters of semantic context allowed per prompt.
    pub semantic_max_chars: usize,
    /// Embedding model; empty disables indexing.
    pub embedding_model: String,
    /// Stop the harness after this many actual session tokens; 0 is unlimited.
    pub max_session_tokens: usize,
    /// Stop the harness after this estimated session cost; 0 is unlimited.
    pub max_session_cost_usd: f64,
    /// Optional `server/tool` allowlist; empty means every tool.
    pub allowed_tools: Vec<String>,
    /// `server/tool` entries that are never offered or called.
    pub denied_tools: Vec<String>,
    /// Offer only `native/code` among native tools. MCP and plugin tools keep
    /// their own allow/deny policy.
    pub code_only: bool,
    /// Additional attempts after a retryable request failure.
    pub retry_attempts: usize,
    /// Base backoff delay; doubles per attempt.
    pub retry_base_ms: u64,
    /// Maximum backoff delay.
    pub retry_max_ms: u64,
    /// AI panel width as a percentage of the terminal width.
    pub panel_width: u16,
    /// Request SSE streaming from the provider.
    pub stream: bool,
    /// Keep the transcript and conversation across restarts.
    pub persist_history: bool,
    /// Allow the explicit background-agent command.
    pub background_agents: bool,
    /// Run pending objectives sequentially after ai_queue_objectives.
    pub agent_auto_queue: bool,
    /// Optional input price in USD per million prompt tokens.
    pub input_cost_per_million: f64,
    /// Optional output price in USD per million completion tokens.
    pub output_cost_per_million: f64,
    /// OS keyring service name; empty disables keyring lookup.
    pub keyring_service: String,
    /// OS keyring account name.
    pub keyring_account: String,
    /// Tools auto-approved for background agents; empty keeps confirmation.
    pub background_auto_tools: Vec<String>,
    /// `always-ask`, `write`, or `yolo`; unknown values fall back to always-ask.
    pub approval_mode: String,
    /// Paths whose tools always prompt, even under a grant or a wider mode.
    pub restricted_folders: Vec<String>,
    /// Maximum model rounds for one `native/task` subagent.
    pub subagent_max_rounds: usize,
    /// Stop a subagent after this many actual tokens; 0 is unlimited.
    pub subagent_max_tokens: usize,
    /// Named API providers; `active_provider` selects the one whose values are
    /// copied over the fields above at load time.
    pub providers: std::collections::BTreeMap<String, ProviderConfig>,
    /// Provider names to try in order after an exhausted request fails.
    pub fallback_providers: Vec<String>,
    /// Name in `providers` to activate; empty keeps the top-level settings.
    pub active_provider: String,
    /// Capabilities keyed by model id. A model entry in the active provider
    /// wins over a top-level entry with the same id.
    pub model_configs: std::collections::BTreeMap<String, ModelConfig>,
}

/// Per-model capabilities. Empty or zero fields keep the provider defaults.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelConfig {
    /// Advertised context window; overrides `max_context_tokens` for this model.
    pub context_window: usize,
    /// Zero keeps the provider's `max_output_tokens`.
    pub max_output_tokens: usize,
    /// Ask the provider to enable reasoning/thinking for this model.
    pub reasoning: bool,
    /// Declared input modalities: `text` and/or `image`. Empty means unset.
    pub input: Vec<String>,
}

/// One named OpenAI-compatible endpoint and the key used to reach it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub base_url: String,
    pub model: String,
    /// Models offered in the model picker for this provider. The configured
    /// `model` is listed even when it is missing here.
    pub models: Vec<String>,
    /// Empty keeps the top-level `api_format`.
    pub api_format: String,
    /// Zero keeps the top-level `max_output_tokens`.
    pub max_output_tokens: usize,
    pub api_key_env: String,
    pub api_key: String,
    pub keyring_service: String,
    pub keyring_account: String,
    /// Capabilities for this provider's models.
    pub model_configs: std::collections::BTreeMap<String, ModelConfig>,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://openrouter.ai/api/v1".to_string(),
            model: "openai/gpt-4o-mini".to_string(),
            api_format: "openai".to_string(),
            max_output_tokens: 4_096,
            api_key_env: "OPENROUTER_API_KEY".to_string(),
            api_key: String::new(),
            timeout_secs: 60,
            max_context_tokens: 16_000,
            max_tool_output_chars: 20_000,
            max_history_turns: 24,
            auto_context: false,
            auto_context_files: 4,
            auto_context_chars: 12_000,
            workspace_rules: true,
            compact_history: true,
            idle_compact: false,
            compaction_provider: String::new(),
            subagent_provider: String::new(),
            vision_provider: String::new(),
            workspace_memory: true,
            verify: BTreeMap::new(),
            verify_after_edit: false,
            verify_after_edit_command: String::new(),
            semantic_memory: false,
            semantic_top_k: 6,
            semantic_max_chars: 8_000,
            embedding_model: String::new(),
            max_session_tokens: 0,
            max_session_cost_usd: 0.0,
            allowed_tools: Vec::new(),
            denied_tools: Vec::new(),
            code_only: false,
            retry_attempts: 2,
            retry_base_ms: 500,
            retry_max_ms: 8_000,
            panel_width: 20,
            stream: true,
            persist_history: false,
            background_agents: false,
            agent_auto_queue: false,
            input_cost_per_million: 0.0,
            output_cost_per_million: 0.0,
            keyring_service: String::new(),
            keyring_account: String::new(),
            background_auto_tools: Vec::new(),
            approval_mode: "always-ask".to_string(),
            restricted_folders: Vec::new(),
            subagent_max_rounds: 6,
            subagent_max_tokens: 0,
            providers: BTreeMap::new(),
            fallback_providers: Vec::new(),
            active_provider: String::new(),
            model_configs: BTreeMap::new(),
        }
    }
}

impl AiConfig {
    /// Copy a named provider over the effective fields. False when the name is
    /// unknown, which leaves the current settings alone.
    pub fn activate(&mut self, name: &str) -> bool {
        let Some(provider) = self.providers.get(name).cloned() else {
            return false;
        };
        self.active_provider = name.to_string();
        self.base_url = provider.base_url;
        self.model = provider.model;
        if !provider.api_format.trim().is_empty() {
            self.api_format = provider.api_format;
        }
        if provider.max_output_tokens > 0 {
            self.max_output_tokens = provider.max_output_tokens;
        }
        self.api_key_env = provider.api_key_env;
        self.api_key = provider.api_key;
        self.keyring_service = provider.keyring_service;
        self.keyring_account = provider.keyring_account;
        true
    }

    /// Effective settings for a compaction or branch-summary request.
    pub fn summary_config(&self) -> Self {
        self.role_config(&self.compaction_provider)
    }

    /// Effective settings for a native/task subagent.
    pub fn subagent_config(&self) -> Self {
        self.role_config(&self.subagent_provider)
    }

    /// Effective settings for a request that carries image parts.
    pub fn vision_config(&self) -> Self {
        self.role_config(&self.vision_provider)
    }

    /// Capabilities for the active model, preferring the provider table.
    pub fn model_config(&self) -> Option<&ModelConfig> {
        self.providers
            .get(&self.active_provider)
            .and_then(|provider| provider.model_configs.get(&self.model))
            .or_else(|| self.model_configs.get(&self.model))
    }

    /// Prompt budget: the active model's window when declared.
    pub fn context_limit(&self) -> usize {
        self.model_config()
            .map(|model| model.context_window)
            .filter(|window| *window > 0)
            .unwrap_or(self.max_context_tokens)
    }

    /// Output cap: the active model's limit when declared.
    pub fn model_output_limit(&self) -> usize {
        self.model_config()
            .map(|model| model.max_output_tokens)
            .filter(|limit| *limit > 0)
            .unwrap_or(self.max_output_tokens)
    }

    /// Whether the active model asks for reasoning/thinking.
    pub fn reasoning_enabled(&self) -> bool {
        self.model_config().is_some_and(|model| model.reasoning)
    }

    /// False only when the model declares modalities without `image`.
    pub fn accepts_image_input(&self) -> bool {
        self.model_config().is_none_or(|model| {
            model.input.is_empty() || model.input.iter().any(|input| input == "image")
        })
    }

    /// Drop per-model overrides so an explicit `max_context_tokens` applies.
    pub fn clear_model_configs(&mut self) {
        self.model_configs.clear();
        for provider in self.providers.values_mut() {
            provider.model_configs.clear();
        }
    }

    fn role_config(&self, provider: &str) -> Self {
        let mut config = self.clone();
        if !provider.is_empty() {
            config.activate(provider);
        }
        config
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalConfig {
    /// Height of the bottom terminal panel in rows.
    pub height: u16,
    /// Shell executable; empty or missing uses `$SHELL`, then `/bin/sh`.
    pub shell: Option<String>,
    /// Lines kept in the panel's scrollback.
    pub scrollback: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            height: 12,
            shell: None,
            scrollback: 2000,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorConfig {
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub line_numbers: bool,
    pub auto_indent: bool,
    pub word_wrap: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
            line_numbers: true,
            auto_indent: true,
            word_wrap: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ExplorerConfig {
    pub visible: bool,
    /// Percentage of the terminal width, clamped to `5..=50`.
    pub width: u16,
    /// Show dotfiles and entries ignored by `.gitignore` (for example `.env`).
    pub show_hidden: bool,
}

impl Default for ExplorerConfig {
    fn default() -> Self {
        Self {
            visible: true,
            width: 20,
            show_hidden: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: String,
    pub show_status_bar: bool,
    pub show_document_tabs: bool,
    pub show_workspace_tabs: bool,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: "default".to_string(),
            show_status_bar: true,
            show_document_tabs: true,
            show_workspace_tabs: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct KeysConfig {
    pub preset: Option<String>,
    pub global: BTreeMap<String, String>,
    pub editing: BTreeMap<String, String>,
    pub explorer: BTreeMap<String, String>,
    /// Where the section was read from, for line-numbered binding warnings.
    #[serde(skip)]
    pub source: Option<ConfigSource>,
}

#[derive(Clone, Debug)]
pub struct ConfigSource {
    pub path: PathBuf,
    pub text: String,
}

impl ConfigSource {
    /// `path:line:` prefix for a section header or a key inside it.
    pub fn prefix(&self, section: &str, key: Option<&str>) -> String {
        match self.line_of(section, key) {
            Some(line) => format!("{}:{line}: ", self.path.display()),
            None => format!("{}: ", self.path.display()),
        }
    }

    fn line_of(&self, section: &str, key: Option<&str>) -> Option<usize> {
        let mut inside = false;
        let mut fallback = None;
        for (index, line) in self.text.lines().enumerate() {
            let trimmed = line.trim();
            if let Some(name) = trimmed
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                inside = name.trim() == section;
                if inside && key.is_none() {
                    return Some(index + 1);
                }
                continue;
            }
            let Some(key) = key else {
                continue;
            };
            let found = trimmed
                .split('=')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            if found == key {
                if inside {
                    return Some(index + 1);
                }
                // Nested tables such as `[keys.global]` live below the parent
                // section; use the first matching key there as a fallback.
                fallback.get_or_insert(index + 1);
            }
        }
        fallback
    }
}

impl KeysConfig {
    /// Prefix for a binding warning, with the config path and line when known.
    pub fn warning_prefix(&self, scope: &str, action: &str) -> String {
        match &self.source {
            Some(source) => source.prefix(&format!("keys.{scope}"), Some(action)),
            None => format!("[keys.{scope}] "),
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("i3-editor"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config").join("i3-editor"))
}

/// Per-workspace directory for AI history and session logs. The canonical
/// root is hashed so equivalent path spellings share one bucket.
pub fn ai_workspace_dir(root: &Path) -> Option<PathBuf> {
    config_dir().map(|base| ai_workspace_dir_for(&base, root))
}

pub(crate) fn ai_workspace_dir_for(base: &Path, root: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let hash: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut name: String = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("workspace")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    if name.is_empty() {
        name.push_str("workspace");
    }
    base.join("ai").join(format!("{name}-{hash}"))
}

pub fn themes_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("themes"))
}

pub fn lsp_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("lsp"))
}

pub fn managed_lsp_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("lsp.toml"))
}

pub fn load_managed_lsp() -> (LspConfig, Vec<String>) {
    let Some(path) = managed_lsp_path() else {
        return (LspConfig::default(), Vec::new());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (LspConfig::default(), Vec::new());
        }
        Err(error) => {
            return (
                LspConfig::default(),
                vec![format!("cannot read {}: {error}", path.display())],
            );
        }
    };
    match toml::from_str::<LspConfig>(&text) {
        Ok(config) => (config, Vec::new()),
        Err(error) => (
            LspConfig::default(),
            vec![format!("{} is not valid LSP TOML: {error}", path.display())],
        ),
    }
}

/// Merge installer-managed servers. An explicit `[lsp.<name>]` in the user
/// config always wins, so an install never silently overrides a hand-written
/// command.
pub fn merge_managed_lsp(config: &mut AppConfig) -> Vec<String> {
    let (managed, warnings) = load_managed_lsp();
    merge_lsp_config(config, managed);
    warnings
}

fn merge_lsp_config(config: &mut AppConfig, managed: LspConfig) {
    for (key, server) in managed.servers {
        config.lsp.servers.entry(key).or_insert(server);
    }
}

pub fn persist_lsp_server(key: &str, server: &LspServerConfig) -> std::io::Result<()> {
    let (mut managed, _) = load_managed_lsp();
    managed.servers.insert(key.to_string(), server.clone());
    write_managed_lsp(&managed)
}

/// Remove one installer-managed server and return its old command config.
pub fn take_managed_lsp_server(key: &str) -> std::io::Result<Option<LspServerConfig>> {
    let (mut managed, _) = load_managed_lsp();
    let Some(server) = managed.servers.remove(key) else {
        return Ok(None);
    };
    write_managed_lsp(&managed)?;
    Ok(Some(server))
}

/// Write a file that may carry credentials: owner-only permissions, because
/// MCP server entries can hold authorization headers and environment names.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    crate::editor::document::write_atomic(path, text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn write_managed_lsp(managed: &LspConfig) -> std::io::Result<()> {
    let Some(path) = managed_lsp_path() else {
        return Err(std::io::Error::other("no config directory"));
    };
    let text = toml::to_string(managed).map_err(std::io::Error::other)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    crate::editor::document::write_atomic(&path, text.as_bytes())
}

#[derive(Default, Deserialize, Serialize)]
struct McpTrustFile {
    #[serde(default)]
    trusted: Vec<String>,
}

pub fn mcp_trust_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("mcp_trust.toml"))
}

pub fn load_mcp_trust() -> (HashSet<String>, Vec<String>) {
    let Some(path) = mcp_trust_path() else {
        return (HashSet::new(), Vec::new());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (HashSet::new(), Vec::new());
        }
        Err(error) => {
            return (
                HashSet::new(),
                vec![format!("cannot read {}: {error}", path.display())],
            );
        }
    };
    match toml::from_str::<McpTrustFile>(&text) {
        Ok(file) => (file.trusted.into_iter().collect(), Vec::new()),
        Err(error) => (
            HashSet::new(),
            vec![format!(
                "{} is not valid MCP trust TOML: {error}",
                path.display()
            )],
        ),
    }
}

fn render_mcp_trust(trusted: &HashSet<String>) -> String {
    let mut values: Vec<String> = trusted.iter().cloned().collect();
    values.sort_unstable();
    toml::to_string(&McpTrustFile { trusted: values }).unwrap_or_default()
}

pub fn save_mcp_trust(trusted: &HashSet<String>) -> std::io::Result<()> {
    let Some(path) = mcp_trust_path() else {
        return Err(std::io::Error::other("no config directory"));
    };
    let text = render_mcp_trust(trusted);
    write_private(&path, &text)
}

pub fn managed_mcp_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("mcp.toml"))
}

pub fn load_managed_mcp() -> (McpConfig, Vec<String>) {
    let Some(path) = managed_mcp_path() else {
        return (McpConfig::default(), Vec::new());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (McpConfig::default(), Vec::new());
        }
        Err(error) => {
            return (
                McpConfig::default(),
                vec![format!("cannot read {}: {error}", path.display())],
            );
        }
    };
    match toml::from_str::<McpConfig>(&text) {
        Ok(config) => (config, Vec::new()),
        Err(error) => (
            McpConfig::default(),
            vec![format!("{} is not valid MCP TOML: {error}", path.display())],
        ),
    }
}

pub fn merge_managed_mcp(config: &mut AppConfig) -> Vec<String> {
    let (managed, warnings) = load_managed_mcp();
    merge_mcp_config(config, managed);
    warnings
}

fn merge_mcp_config(config: &mut AppConfig, managed: McpConfig) {
    for (key, server) in managed.servers {
        config.mcp.servers.entry(key).or_insert(server);
    }
}

fn write_managed_mcp(managed: &McpConfig) -> std::io::Result<()> {
    let Some(path) = managed_mcp_path() else {
        return Err(std::io::Error::other("no config directory"));
    };
    let text = toml::to_string(managed).map_err(std::io::Error::other)?;
    write_private(&path, &text)
}

pub fn persist_mcp_server(key: &str, server: &crate::mcp::McpServerConfig) -> std::io::Result<()> {
    let (mut managed, _) = load_managed_mcp();
    managed.servers.insert(key.to_string(), server.clone());
    write_managed_mcp(&managed)
}

#[derive(Default, Deserialize, Serialize)]
struct McpRecentFile {
    #[serde(flatten)]
    servers: BTreeMap<String, Vec<String>>,
}

pub fn mcp_recent_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("mcp_recent.toml"))
}

pub fn load_mcp_recent() -> (BTreeMap<String, Vec<String>>, Vec<String>) {
    let Some(path) = mcp_recent_path() else {
        return (BTreeMap::new(), Vec::new());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (BTreeMap::new(), Vec::new());
        }
        Err(error) => {
            return (
                BTreeMap::new(),
                vec![format!("cannot read {}: {error}", path.display())],
            );
        }
    };
    match toml::from_str::<McpRecentFile>(&text) {
        Ok(file) => (file.servers, Vec::new()),
        Err(error) => (
            BTreeMap::new(),
            vec![format!(
                "{} is not valid MCP recent TOML: {error}",
                path.display()
            )],
        ),
    }
}

fn render_mcp_recent(recent: &BTreeMap<String, Vec<String>>) -> String {
    toml::to_string(&McpRecentFile {
        servers: recent.clone(),
    })
    .unwrap_or_default()
}

pub fn save_mcp_recent(recent: &BTreeMap<String, Vec<String>>) -> std::io::Result<()> {
    let Some(path) = mcp_recent_path() else {
        return Err(std::io::Error::other("no config directory"));
    };
    let text = render_mcp_recent(recent);
    write_private(&path, &text)
}

/// Create the config directory if needed and keep it owner-only, since it holds
/// MCP entries, the session, and possibly an API key.
pub fn ensure_config_dir() -> Option<PathBuf> {
    let dir = config_dir()?;
    create_private_dir(&dir);
    Some(dir)
}

fn create_private_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
}

pub fn default_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.toml"))
}

pub fn history_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("history.toml"))
}

pub fn load() -> (AppConfig, Vec<String>) {
    match default_path() {
        Some(path) => {
            let (mut config, mut warnings) = load_from(&path);
            warnings.extend(merge_managed_lsp(&mut config));
            warnings.extend(merge_managed_mcp(&mut config));
            (config, warnings)
        }
        None => (AppConfig::default(), Vec::new()),
    }
}

pub fn load_from(path: &Path) -> (AppConfig, Vec<String>) {
    let mut warnings = Vec::new();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (AppConfig::default(), warnings);
        }
        Err(error) => {
            warnings.push(format!("cannot read {}: {error}", path.display()));
            return (AppConfig::default(), warnings);
        }
    };

    let value: toml::Value = match toml::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            warnings.push(format!("{} is not valid TOML: {error}", path.display()));
            return (AppConfig::default(), warnings);
        }
    };

    let source = ConfigSource {
        path: path.to_path_buf(),
        text: text.clone(),
    };
    const SECTIONS: [&str; 10] = [
        "editor",
        "explorer",
        "appearance",
        "terminal",
        "keys",
        "lsp",
        "mcp",
        "ai",
        "git",
        "lua",
    ];
    if let Some(table) = value.as_table() {
        for key in table.keys() {
            if !SECTIONS.contains(&key.as_str()) {
                warnings.push(format!(
                    "{}unknown section [{key}] ignored",
                    source.prefix(key, None)
                ));
            }
        }
    }

    for (name, keys) in [
        ("editor", EDITOR_KEYS),
        ("explorer", EXPLORER_KEYS),
        ("appearance", APPEARANCE_KEYS),
        ("terminal", TERMINAL_KEYS),
        ("keys", KEYS_KEYS),
        ("git", GIT_KEYS),
        ("ai", AI_KEYS),
        ("lua", LUA_KEYS),
    ] {
        warn_unknown_keys(&value, name, keys, &source, &mut warnings);
    }

    let mut config = AppConfig::default();
    take_section(&value, "editor", &mut config.editor, &source, &mut warnings);
    take_section(
        &value,
        "explorer",
        &mut config.explorer,
        &source,
        &mut warnings,
    );
    take_section(
        &value,
        "appearance",
        &mut config.appearance,
        &source,
        &mut warnings,
    );
    take_section(
        &value,
        "terminal",
        &mut config.terminal,
        &source,
        &mut warnings,
    );
    take_section(&value, "keys", &mut config.keys, &source, &mut warnings);
    take_section(&value, "lsp", &mut config.lsp, &source, &mut warnings);
    take_section(&value, "mcp", &mut config.mcp, &source, &mut warnings);
    take_section(&value, "ai", &mut config.ai, &source, &mut warnings);
    take_section(&value, "git", &mut config.git, &source, &mut warnings);
    take_section(&value, "lua", &mut config.lua, &source, &mut warnings);
    config.keys.source = Some(source);
    if config.git.binary.trim().is_empty() {
        config.git.binary = "git".to_string();
    }
    config.lua.time_budget_ms = config.lua.time_budget_ms.clamp(10, 5_000);
    // Rendering casts this to `u16`; 65536 would wrap to 0 and divide by zero.
    config.editor.tab_size = config.editor.tab_size.clamp(1, 32);
    config.explorer.width = config.explorer.width.clamp(5, 50);
    config.terminal.height = config.terminal.height.clamp(3, 60);
    config.terminal.scrollback = config.terminal.scrollback.clamp(100, 100_000);
    config.ai.timeout_secs = config.ai.timeout_secs.clamp(1, 600);
    config.ai.max_context_tokens = config.ai.max_context_tokens.clamp(512, 10_000_000);
    config.ai.max_tool_output_chars = config.ai.max_tool_output_chars.clamp(500, 1_000_000);
    config.ai.max_history_turns = config.ai.max_history_turns.clamp(1, 500);
    config.ai.auto_context_files = config.ai.auto_context_files.clamp(1, 20);
    config.ai.auto_context_chars = config.ai.auto_context_chars.clamp(500, 200_000);
    config
        .ai
        .verify
        .retain(|name, verify| !name.trim().is_empty() && !verify.command.trim().is_empty());
    for verify in config.ai.verify.values_mut() {
        verify.args.truncate(64);
        verify.timeout_secs = verify.timeout_secs.clamp(1, 600);
    }
    config.ai.max_session_tokens = config.ai.max_session_tokens.min(1_000_000_000);
    config.ai.max_session_cost_usd = config.ai.max_session_cost_usd.max(0.0);
    config.ai.input_cost_per_million = config.ai.input_cost_per_million.max(0.0);
    config.ai.output_cost_per_million = config.ai.output_cost_per_million.max(0.0);
    config.ai.retry_attempts = config.ai.retry_attempts.clamp(0, 5);
    config.ai.retry_base_ms = config.ai.retry_base_ms.clamp(50, 60_000);
    config.ai.retry_max_ms = config.ai.retry_max_ms.clamp(100, 120_000);
    config.ai.panel_width = config.ai.panel_width.clamp(15, 40);
    let approval_mode = config.ai.approval_mode.trim().to_ascii_lowercase();
    if crate::ai::approval::Mode::parse(&approval_mode).is_some() {
        config.ai.approval_mode = approval_mode;
    } else {
        warnings.push(format!(
            "ai.approval_mode [{}] is not always-ask, write, or yolo; using always-ask",
            config.ai.approval_mode
        ));
        config.ai.approval_mode = "always-ask".to_string();
    }
    config
        .ai
        .restricted_folders
        .retain(|folder| !folder.trim().is_empty());
    normalize_ai_format(&mut config.ai, &mut warnings);
    config.ai.subagent_max_rounds = config.ai.subagent_max_rounds.clamp(1, 32);
    config.ai.subagent_max_tokens = config.ai.subagent_max_tokens.min(1_000_000_000);
    config.ai.semantic_top_k = config.ai.semantic_top_k.clamp(1, 50);
    config.ai.semantic_max_chars = config.ai.semantic_max_chars.clamp(500, 100_000);
    normalize_ai_providers(&mut config.ai, &mut warnings);
    if !config.ai.api_key.trim().is_empty() && readable_by_others(path) {
        warnings.push(format!(
            "{} stores ai.api_key and is readable by other users; use keyring_service or \
             api_key_env, or chmod 600 it",
            path.display()
        ));
    }
    (config, warnings)
}

/// Whether other users can read `path`; the AI key must not live there.
#[cfg(unix)]
fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o077 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn readable_by_others(_path: &Path) -> bool {
    false
}

const EDITOR_KEYS: &[&str] = &[
    "tab_size",
    "insert_spaces",
    "line_numbers",
    "auto_indent",
    "word_wrap",
];
const EXPLORER_KEYS: &[&str] = &["visible", "width", "show_hidden"];
const APPEARANCE_KEYS: &[&str] = &[
    "theme",
    "show_status_bar",
    "show_document_tabs",
    "show_workspace_tabs",
];
const TERMINAL_KEYS: &[&str] = &["height", "shell", "scrollback"];
const GIT_KEYS: &[&str] = &["binary"];
fn normalize_ai_format(ai: &mut AiConfig, warnings: &mut Vec<String>) {
    let api_format = ai.api_format.trim().to_ascii_lowercase();
    if matches!(
        api_format.as_str(),
        "openai" | "responses" | "openai-responses" | "anthropic"
    ) {
        ai.api_format = api_format;
    } else {
        warnings.push(format!(
            "ai.api_format [{}] is not openai, responses, or anthropic; using openai",
            ai.api_format
        ));
        ai.api_format = "openai".to_string();
    }
    ai.max_output_tokens = ai.max_output_tokens.clamp(1, 65_536);
    normalize_model_configs(&mut ai.model_configs, warnings);
    for provider in ai.providers.values_mut() {
        normalize_model_configs(&mut provider.model_configs, warnings);
    }
}

fn normalize_ai_providers(ai: &mut AiConfig, warnings: &mut Vec<String>) {
    let mut seen = std::collections::BTreeSet::new();
    ai.fallback_providers = ai
        .fallback_providers
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    for name in &ai.fallback_providers {
        if !ai.providers.contains_key(name) {
            warnings.push(format!(
                "ai.fallback_providers [{name}] is not defined under [ai.providers]; ignored"
            ));
        }
    }
    ai.fallback_providers
        .retain(|name| ai.providers.contains_key(name));
    for (label, provider) in [
        ("compaction_provider", &mut ai.compaction_provider),
        ("subagent_provider", &mut ai.subagent_provider),
        ("vision_provider", &mut ai.vision_provider),
    ] {
        *provider = provider.trim().to_string();
        if !provider.is_empty() && !ai.providers.contains_key(provider) {
            warnings.push(format!(
                "ai.{label} [{provider}] is not defined under [ai.providers]; using the active provider"
            ));
            provider.clear();
        }
    }
    let active = ai.active_provider.trim().to_string();
    for provider in ai.providers.values_mut() {
        let mut seen = std::collections::BTreeSet::new();
        provider.models = provider
            .models
            .iter()
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty() && seen.insert(model.clone()))
            .collect();
    }
    if !active.is_empty() && !ai.activate(&active) {
        warnings.push(format!(
            "ai.active_provider [{active}] is not defined under [ai.providers]; \
             using the top-level settings"
        ));
    }
}

fn normalize_model_configs(
    models: &mut std::collections::BTreeMap<String, ModelConfig>,
    warnings: &mut Vec<String>,
) {
    let trimmed: std::collections::BTreeMap<String, ModelConfig> = std::mem::take(models)
        .into_iter()
        .filter_map(|(name, model)| {
            let name = name.trim().to_string();
            (!name.is_empty()).then_some((name, model))
        })
        .collect();
    *models = trimmed;
    for (name, model) in models.iter_mut() {
        if model.context_window > 0 {
            model.context_window = model.context_window.clamp(512, 10_000_000);
        }
        if model.max_output_tokens > 0 {
            model.max_output_tokens = model.max_output_tokens.clamp(1, 65_536);
        }
        model.input = normalize_model_inputs(name, &model.input, warnings);
    }
}

fn normalize_model_inputs(
    name: &str,
    raw_inputs: &[String],
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let mut inputs = Vec::new();
    for raw in raw_inputs {
        let input = raw.trim().to_ascii_lowercase();
        if input.is_empty() {
            continue;
        }
        if !matches!(input.as_str(), "text" | "image") {
            warnings.push(format!(
                "ai model [{name}] input [{raw}] is not text or image; ignored"
            ));
            continue;
        }
        if !inputs.contains(&input) {
            inputs.push(input);
        }
    }
    inputs
}

const AI_KEYS: &[&str] = &[
    "providers",
    "model_configs",
    "active_provider",
    "fallback_providers",
    "verify_after_edit",
    "verify_after_edit_command",
    "semantic_memory",
    "semantic_top_k",
    "semantic_max_chars",
    "embedding_model",
    "base_url",
    "model",
    "api_format",
    "max_output_tokens",
    "api_key_env",
    "api_key",
    "timeout_secs",
    "max_context_tokens",
    "max_tool_output_chars",
    "max_history_turns",
    "auto_context",
    "auto_context_files",
    "auto_context_chars",
    "workspace_rules",
    "compact_history",
    "idle_compact",
    "compaction_provider",
    "subagent_provider",
    "vision_provider",
    "workspace_memory",
    "verify",
    "max_session_tokens",
    "max_session_cost_usd",
    "allowed_tools",
    "denied_tools",
    "code_only",
    "retry_attempts",
    "retry_base_ms",
    "retry_max_ms",
    "panel_width",
    "stream",
    "persist_history",
    "background_agents",
    "agent_auto_queue",
    "input_cost_per_million",
    "output_cost_per_million",
    "keyring_service",
    "keyring_account",
    "background_auto_tools",
    "approval_mode",
    "restricted_folders",
    "subagent_max_rounds",
    "subagent_max_tokens",
];
const LUA_KEYS: &[&str] = &["enabled", "allow_file", "allow_process", "time_budget_ms"];
const KEYS_KEYS: &[&str] = &["preset", "global", "editing", "explorer"];

/// Report keys the loader does not understand without discarding the rest of
/// the section, matching the per-entry fallback contract.
fn warn_unknown_keys(
    value: &toml::Value,
    name: &str,
    known: &[&str],
    source: &ConfigSource,
    warnings: &mut Vec<String>,
) {
    let Some(section) = value.get(name).and_then(toml::Value::as_table) else {
        return;
    };
    for key in section.keys() {
        if !known.contains(&key.as_str()) {
            warnings.push(format!(
                "{}[{name}] unknown key {key} ignored",
                source.prefix(name, Some(key))
            ));
        }
    }
}

fn take_section<T: for<'de> Deserialize<'de> + std::fmt::Debug>(
    value: &toml::Value,
    name: &str,
    target: &mut T,
    source: &ConfigSource,
    warnings: &mut Vec<String>,
) {
    let Some(section) = value.get(name) else {
        return;
    };
    match section.clone().try_into::<T>() {
        Ok(parsed) => *target = parsed,
        Err(error) => {
            let prefix = match error_key(&error) {
                Some(key) => source.prefix(name, Some(&key)),
                None => source.prefix(name, None),
            };
            warnings.push(format!("{prefix}[{name}] ignored: {error}"));
        }
    }
}

/// `toml` reports the failing field only inside its display text
/// (`... in `tab_size``), so recover it to point at the entry's line.
fn error_key(error: &toml::de::Error) -> Option<String> {
    let text = error.to_string();
    let path = text.rsplit_once("in `")?.1.split_once('`')?.0;
    // KeysConfig errors report `global.save`; the line holds `save`.
    Some(path.rsplit('.').next().unwrap_or(path).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_defaults_without_warnings() {
        let (config, warnings) = load_from(Path::new("/nonexistent/i3-editor/config.toml"));
        assert!(warnings.is_empty());
        assert_eq!(config.editor.tab_size, 4);
        assert_eq!(config.explorer.width, 20);
    }

    #[test]
    fn defaults_fill_missing_sections() {
        let dir = std::env::temp_dir().join(format!("i3-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = 2\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty());
        assert_eq!(config.editor.tab_size, 2);
        assert!(config.editor.auto_indent);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_out_of_range_tab_size_is_clamped() {
        let dir = std::env::temp_dir().join(format!("i3-config-tab-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = 65536\n").expect("write");
        let (config, _warnings) = load_from(&path);
        assert_eq!(config.editor.tab_size, 32);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_broken_section_is_reported_and_replaced() {
        let dir = std::env::temp_dir().join(format!("i3-config-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = \"four\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(config.editor.tab_size, 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn verify_commands_parse_and_are_bounded() {
        let dir = std::env::temp_dir().join(format!("i3-config-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai.verify.test]\ncommand = \"cargo\"\nargs = [\"test\", \"--locked\"]\ntimeout_secs = 0\nsandbox = true\n\n[ai.verify.empty]\ncommand = \"\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        let verify = config.ai.verify.get("test").expect("test");
        assert_eq!(verify.command, "cargo");
        assert_eq!(verify.args, ["test", "--locked"]);
        assert_eq!(verify.timeout_secs, 1);
        assert!(verify.sandbox);
        assert!(!config.ai.verify.contains_key("empty"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ai_config_is_read_and_timeout_is_clamped() {
        let dir = std::env::temp_dir().join(format!("i3-config-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nbase_url = \"http://localhost:11434/v1\"\nmodel = \"local\"\napi_key_env = \"LOCAL_KEY\"\ntimeout_secs = 9999\nmax_context_tokens = 4096\nmax_tool_output_chars = 1000\nmax_history_turns = 6\nauto_context = true\nauto_context_files = 3\nauto_context_chars = 4000\nmax_session_tokens = 9000\nmax_session_cost_usd = 0.25\nallowed_tools = [\"mock/echo\"]\ndenied_tools = [\"mock/add\"]\ncode_only = true\nretry_attempts = 4\nretry_base_ms = 100\nretry_max_ms = 2000\npanel_width = 35\ninput_cost_per_million = 1.5\noutput_cost_per_million = 6.0\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.ai.base_url, "http://localhost:11434/v1");
        assert_eq!(config.ai.model, "local");
        assert_eq!(config.ai.api_key_env, "LOCAL_KEY");
        assert_eq!(config.ai.timeout_secs, 600);
        assert_eq!(config.ai.max_context_tokens, 4096);
        assert_eq!(config.ai.max_tool_output_chars, 1000);
        assert_eq!(config.ai.max_history_turns, 6);
        assert!(config.ai.auto_context);
        assert_eq!(config.ai.auto_context_files, 3);
        assert_eq!(config.ai.auto_context_chars, 4000);
        assert_eq!(config.ai.max_session_tokens, 9000);
        assert_eq!(config.ai.max_session_cost_usd, 0.25);
        assert_eq!(config.ai.allowed_tools, ["mock/echo"]);
        assert_eq!(config.ai.denied_tools, ["mock/add"]);
        assert!(config.ai.code_only);
        assert_eq!(config.ai.retry_attempts, 4);
        assert_eq!(config.ai.retry_base_ms, 100);
        assert_eq!(config.ai.retry_max_ms, 2000);
        assert_eq!(config.ai.panel_width, 35);
        assert_eq!(config.ai.input_cost_per_million, 1.5);
        assert_eq!(config.ai.output_cost_per_million, 6.0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mcp_servers_are_read_from_nested_tables() {
        let dir = std::env::temp_dir().join(format!("i3-config-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[mcp.filesystem]\ncommand = \"npx\"\nargs = [\"-y\", \"server\"]\ncwd = \"/tmp\"\nenv = { TOKEN = \"x\" }\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        let server = config.mcp.servers.get("filesystem").expect("mcp server");
        assert_eq!(server.command, "npx");
        assert_eq!(server.args, vec!["-y".to_string(), "server".to_string()]);
        assert_eq!(server.cwd.as_deref(), Some(std::path::Path::new("/tmp")));
        assert_eq!(server.env.get("TOKEN").map(String::as_str), Some("x"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_toml_is_reported_and_ignored() {
        let dir = std::env::temp_dir().join(format!("i3-config-syntax-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1);
        assert_eq!(config.editor.tab_size, 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lsp_servers_are_read_from_nested_tables() {
        let dir = std::env::temp_dir().join(format!("i3-config-lsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[lsp.rust]\ncommand = \"rust-analyzer\"\nargs = [\"--stdio\"]\nextensions = [\"rs\"]\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        let rust = config.lsp.servers.get("rust").expect("rust server");
        assert_eq!(rust.command, "rust-analyzer");
        assert_eq!(rust.args, vec!["--stdio".to_string()]);
        assert_eq!(rust.extensions, vec!["rs".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn git_binary_defaults_and_overrides() {
        let dir = std::env::temp_dir().join(format!("i3-config-git-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[git]\nbinary = \"/usr/bin/git\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.git.binary, "/usr/bin/git");

        std::fs::write(&path, "[git]\nbinary = \"\"\n").expect("write");
        let (config, _) = load_from(&path);
        assert_eq!(config.git.binary, "git");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn adding_a_provider_writes_its_block_and_activates_it() {
        let dir = std::env::temp_dir().join(format!("i3-config-provider-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[ai]\nmodel = \"old\"\n").expect("write");

        persist_provider_at(
            &path,
            "local",
            "http://127.0.0.1:11434/v1",
            "qwen2.5-coder",
            "OLLAMA",
            "",
        )
        .expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        let value: toml::Value = toml::from_str(&text).expect("valid toml");
        assert_eq!(
            value["ai"]["providers"]["local"]["model"].as_str(),
            Some("qwen2.5-coder")
        );
        assert_eq!(
            value["ai"]["providers"]["local"]["api_key_env"].as_str(),
            Some("OLLAMA")
        );
        assert_eq!(value["ai"]["active_provider"].as_str(), Some("local"));
        assert_eq!(value["ai"]["model"].as_str(), Some("old"));

        // A second save updates the block instead of appending another one.
        persist_provider_at(
            &path,
            "local",
            "http://127.0.0.1:11434/v1",
            "new-model",
            "",
            "",
        )
        .expect("update");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("[ai.providers.local]").count(), 1, "{text}");
        let value: toml::Value = toml::from_str(&text).expect("valid toml");
        assert_eq!(
            value["ai"]["providers"]["local"]["model"].as_str(),
            Some("new-model")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_code_only_toggle_writes_the_root_ai_table() {
        let dir = std::env::temp_dir().join(format!("i3-config-codeonly-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nactive_provider = \"local\"\nmodel = \"old\"\n\n[ai.providers.local]\nmodel = \"old\"\n",
        )
        .expect("write");

        persist_ai_bool_at(&path, "code_only", true).expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        let value: toml::Value = toml::from_str(&text).expect("valid toml");
        assert_eq!(value["ai"]["code_only"].as_bool(), Some(true));
        assert_eq!(
            value["ai"]["providers"]["local"]["model"].as_str(),
            Some("old")
        );
        let (config, _) = load_from(&path);
        assert!(config.ai.code_only);

        persist_ai_bool_at(&path, "code_only", false).expect("persist");
        let (config, _) = load_from(&path);
        assert!(!config.ai.code_only);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_setting_update_lands_in_the_active_provider_block() {
        let dir = std::env::temp_dir().join(format!("i3-config-aiset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nactive_provider = \"local\"\nmodel = \"old\"\n\n[ai.providers.local]\nmodel = \"old\"\n",
        )
        .expect("write");

        persist_ai_value_at(&path, "model", "new").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        let value: toml::Value = toml::from_str(&text).expect("valid toml");
        assert_eq!(
            value["ai"]["providers"]["local"]["model"].as_str(),
            Some("new")
        );
        assert_eq!(value["ai"]["model"].as_str(), Some("old"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_spaced_or_quoted_ai_header_is_still_the_same_table() {
        for text in [
            "[ ai ]\nactive_provider = \"a\"\n",
            "[\"ai\"]\nactive_provider = \"a\"\n",
        ] {
            let updated = set_active_provider(text, "b");
            let value: toml::Value = toml::from_str(&updated).expect("valid toml");
            assert_eq!(
                value["ai"]["active_provider"].as_str(),
                Some("b"),
                "{updated}"
            );
        }
    }

    #[test]
    fn a_lookalike_key_is_not_replaced() {
        let text = "[ai]\nactive_provider_fallback = \"anthropic\"\n";
        let updated = set_active_provider(text, "b");
        let value: toml::Value = toml::from_str(&updated).expect("valid toml");
        assert_eq!(
            value["ai"]["active_provider_fallback"].as_str(),
            Some("anthropic")
        );
        assert_eq!(value["ai"]["active_provider"].as_str(), Some("b"));
    }

    #[test]
    fn a_comment_after_the_ai_header_does_not_duplicate_the_table() {
        let text = "[ai] # provider settings\nactive_provider = \"a\"\n\n[explorer]\nwidth = 20\n";
        let updated = set_active_provider(text, "b");
        assert_eq!(updated.matches("[ai]").count(), 1, "{updated}");
        let value: toml::Value = toml::from_str(&updated).expect("valid toml");
        assert_eq!(value["ai"]["active_provider"].as_str(), Some("b"));
    }

    #[test]
    fn explorer_width_is_clamped() {
        let dir = std::env::temp_dir().join(format!("i3-config-width-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[explorer]\nwidth = 90\n").expect("write");
        let (config, _) = load_from(&path);
        assert_eq!(config.explorer.width, 50);
        std::fs::remove_dir_all(&dir).ok();
    }
}

pub fn persist_theme_at(path: &Path, name: &str) -> std::io::Result<()> {
    let existing = read_for_update(path)?;
    let updated = set_theme_value(&existing, name);
    write_private(path, &updated)
}

/// Record the selected AI provider in the `[ai]` table, leaving the rest of the
/// file (comments, ordering) intact. Owner-only, because the file may hold a key.
pub fn persist_active_provider_at(path: &Path, name: &str) -> std::io::Result<()> {
    let existing = read_for_update(path)?;
    let updated = set_active_provider(&existing, name);
    write_private(path, &updated)
}

/// Read a config file for an in-place edit. Only a missing file is empty: any
/// other read error must abort the write, or the rename would replace a file
/// the editor could not read with a two-line stub.
fn read_for_update(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

/// Quote a TOML basic string.
fn toml_string(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Header text of a table line, without its comment.
fn table_header(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('[') {
        return None;
    }
    let without_comment = trimmed.split('#').next().unwrap_or("").trim();
    without_comment.ends_with(']').then_some(without_comment)
}

fn section_bounds(lines: &[String], header: &str) -> Option<(usize, usize)> {
    let start = lines
        .iter()
        .position(|line| table_header(line) == Some(header))?;
    let end = lines[start + 1..]
        .iter()
        .position(|line| table_header(line).is_some())
        .map(|offset| start + 1 + offset)
        .unwrap_or(lines.len());
    Some((start, end))
}

fn is_table_key(line: &str, key: &str) -> bool {
    let trimmed = line.split('#').next().unwrap_or("").trim_start();
    let Some((name, _)) = trimmed.split_once('=') else {
        return false;
    };
    unquote_key(name.trim()) == key
}

/// Set `key = "value"` inside `header`, appending the table at the end when the
/// file does not have it yet. Comments and other keys are left alone.
fn set_table_value(text: &str, header: &str, key: &str, value: &str) -> String {
    set_table_line(
        text,
        header,
        key,
        &format!("{key} = {}", toml_string(value)),
    )
}

/// Set one already-rendered `key = value` line inside `header`.
fn set_table_line(text: &str, header: &str, key: &str, line: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    match section_bounds(&lines, header) {
        Some((start, end)) => {
            match (start + 1..end).find(|index| is_table_key(&lines[*index], key)) {
                Some(index) => lines[index] = line.to_string(),
                None => lines.insert(start + 1, line.to_string()),
            }
        }
        None => {
            if lines.last().is_some_and(|last| !last.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(header.to_string());
            lines.push(line.to_string());
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The provider named by `active_provider` in `[ai]`, if any.
fn active_provider_name(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| is_ai_header(line))?;
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.trim_start().starts_with('['))
        .map(|offset| start + 1 + offset)
        .unwrap_or(lines.len());
    for line in &lines[start + 1..end] {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if unquote_key(key.trim()) != "active_provider" {
            continue;
        }
        let value = value.trim().trim_matches('"');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Write one top-level `[ai]` boolean, even with a named provider active.
pub fn persist_ai_bool_at(path: &Path, key: &str, value: bool) -> std::io::Result<()> {
    let text = read_for_update(path)?;
    write_private(
        path,
        &set_table_line(&text, "[ai]", key, &format!("{key} = {value}")),
    )
}

/// Write one `[ai]` key. With a named provider active, its block is updated so
/// the value survives the copy `activate` performs on the next load.
pub fn persist_ai_value_at(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let text = read_for_update(path)?;
    let header = active_provider_name(&text)
        .map(|name| format!("[ai.providers.{name}]"))
        .unwrap_or_else(|| "[ai]".to_string());
    write_private(path, &set_table_value(&text, &header, key, value))
}

/// Add or update `[ai.providers.<name>]` and make it the active provider.
pub fn persist_provider_at(
    path: &Path,
    name: &str,
    base_url: &str,
    model: &str,
    api_key_env: &str,
    api_key: &str,
) -> std::io::Result<()> {
    let text = read_for_update(path)?;
    let header = format!("[ai.providers.{name}]");
    let text = set_table_value(&text, &header, "base_url", base_url);
    let text = set_table_value(&text, &header, "model", model);
    let text = set_table_value(&text, &header, "api_key_env", api_key_env);
    // An empty field keeps an existing key, so editing a provider does not
    // silently drop it.
    let text = if api_key.trim().is_empty() {
        text
    } else {
        set_table_value(&text, &header, "api_key", api_key.trim())
    };
    write_private(path, &set_active_provider(&text, name))
}

/// Record one provider's model and make that provider active, so the model the
/// picker shows is the one the next load copies into the effective settings.
pub fn persist_provider_model_at(path: &Path, name: &str, model: &str) -> std::io::Result<()> {
    let text = read_for_update(path)?;
    let header = format!("[ai.providers.{name}]");
    let text = set_table_value(&text, &header, "model", model);
    write_private(path, &set_active_provider(&text, name))
}

fn set_active_provider(text: &str, name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    let line = format!("active_provider = \"{escaped}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut start = None;
    let mut end = lines.len();
    for (index, current) in lines.iter().enumerate() {
        // Spacing, quotes and trailing comments are all legal TOML; missing the
        // header here would append a second table and corrupt the file.
        if !current.trim_start().starts_with('[') {
            continue;
        }
        if start.is_none() {
            if is_ai_header(current) {
                start = Some(index);
            }
        } else {
            end = index;
            break;
        }
    }
    match start {
        Some(start) => {
            let existing = (start + 1..end).find(|index| is_active_provider_key(&lines[*index]));
            match existing {
                Some(index) => lines[index] = line,
                None => lines.insert(start + 1, line),
            }
        }
        None => {
            if lines.last().is_some_and(|last| !last.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[ai]".to_string());
            lines.push(line);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// True for a table header that opens the `[ai]` table itself, in any legal
/// TOML spelling (`[ai]`, `[ ai ]`, `["ai"]`, with or without a comment).
fn is_ai_header(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.strip_prefix('[') else {
        return false;
    };
    let rest = rest.split('#').next().unwrap_or("").trim_end();
    let Some(inner) = rest.strip_suffix(']') else {
        return false;
    };
    let inner = unquote_key(inner.trim());
    inner == "ai"
}

/// True for a line assigning the `active_provider` key, and only that key:
/// `active_provider_fallback` must survive.
fn is_active_provider_key(line: &str) -> bool {
    let trimmed = line.split('#').next().unwrap_or("").trim_start();
    let Some((key, _)) = trimmed.split_once('=') else {
        return false;
    };
    unquote_key(key.trim()) == "active_provider"
}

fn unquote_key(key: &str) -> &str {
    key.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            key.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(key)
}

fn set_theme_value(text: &str, name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();

    let mut section_start = None;
    let mut section_end = lines.len();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            let header = trimmed.split('#').next().unwrap_or("").trim();
            match section_start {
                Some(_) => {
                    section_end = index;
                    break;
                }
                None if header == "[appearance]" => section_start = Some(index),
                None => {}
            }
        }
    }

    match section_start {
        Some(start) => {
            let key = (start + 1..section_end.min(lines.len())).find(|index| {
                let trimmed = lines[*index].trim_start();
                trimmed
                    .split('=')
                    .next()
                    .map(|name| name.trim() == "theme")
                    .unwrap_or(false)
            });
            match key {
                Some(index) => lines[index] = format!("theme = \"{escaped}\""),
                None => lines.insert(start + 1, format!("theme = \"{escaped}\"")),
            }
        }
        None => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[appearance]".to_string());
            lines.push(format!("theme = \"{escaped}\""));
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod theme_persist_tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-persist-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        dir.join("config.toml")
    }

    #[test]
    fn replaces_theme_and_keeps_other_sections() {
        let path = temp("replace");
        std::fs::write(
            &path,
            "[editor]\ntab_size = 2\n\n[appearance]\n# look\nshow_status_bar = false\ntheme = \"dark\"\n\n[terminal]\nheight = 8\n",
        )
        .expect("write");
        persist_theme_at(&path, "mine").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("theme = \"mine\""), "{text}");
        assert!(text.contains("tab_size = 2"), "{text}");
        assert!(text.contains("height = 8"), "{text}");
        assert!(text.contains("# look"), "{text}");
        assert_eq!(text.matches("theme =").count(), 1, "{text}");
        assert!(!text.contains("theme = \"dark\""), "{text}");
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }

    #[test]
    fn appends_the_section_when_missing() {
        let path = temp("append");
        std::fs::write(&path, "[editor]\ntab_size = 2\n").expect("write");
        persist_theme_at(&path, "light").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("[appearance]"), "{text}");
        assert!(text.contains("theme = \"light\""), "{text}");
        assert!(text.contains("tab_size = 2"), "{text}");
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }

    #[test]
    fn inserts_the_key_into_an_existing_section() {
        let path = temp("insert");
        std::fs::write(
            &path,
            "[appearance]\nshow_status_bar = true\n[terminal]\nheight = 8\n",
        )
        .expect("write");
        persist_theme_at(&path, "high-contrast").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        let appearance = text.find("[appearance]").expect("section");
        let terminal = text.find("[terminal]").expect("terminal");
        let theme = text.find("theme = \"high-contrast\"").expect("theme");
        assert!(appearance < theme && theme < terminal, "{text}");
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }

    #[test]
    fn creates_a_missing_file() {
        let path = temp("create");
        persist_theme_at(&path, "dark").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text, "[appearance]\ntheme = \"dark\"\n");
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }

    #[test]
    fn escapes_quotes_in_the_name() {
        let path = temp("escape");
        persist_theme_at(&path, "a\"b").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("theme = \"a\\\"b\""), "{text}");
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }
}

#[cfg(test)]
mod strict_tests {
    use super::*;

    fn config_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-strict-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn unknown_key_is_reported_and_valid_keys_survive() {
        let dir = config_dir("key");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = 2\ntab_sise = 4\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("tab_sise"), "{warnings:?}");
        assert!(
            warnings[0].contains(&format!("{}:3:", path.display())),
            "warning must name file and line: {warnings:?}"
        );
        assert_eq!(
            config.editor.tab_size, 2,
            "valid keys in the section survive"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_approval_mode_warns_and_restricted_folders_are_kept() {
        let dir = config_dir("approval");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\napproval_mode = \"ask\"\nrestricted_folders = [\"~/secrets\", \"  \"]\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.approval_mode, "always-ask");
        assert_eq!(config.ai.restricted_folders, vec!["~/secrets".to_string()]);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("approval_mode")),
            "{warnings:?}"
        );

        std::fs::write(&path, "[ai]\napproval_mode = \"write\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.approval_mode, "write");
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.contains("approval_mode"))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ai_workspace_directories_are_stable_and_root_scoped() {
        let base = config_dir("aiws");
        let root_a = base.join("a");
        let root_b = base.join("b");
        std::fs::create_dir_all(&root_a).expect("a");
        std::fs::create_dir_all(&root_b).expect("b");
        let first = ai_workspace_dir_for(&base, &root_a);
        assert_eq!(first, ai_workspace_dir_for(&base, &root_a));
        assert_ne!(first, ai_workspace_dir_for(&base, &root_b));
        assert!(first.starts_with(base.join("ai")), "{}", first.display());
        assert!(
            first
                .file_name()
                .is_some_and(|name| name.to_string_lossy().len() > 16)
        );
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn provider_roles_build_summary_and_subagent_configs_without_switching_main() {
        let dir = config_dir("summary-provider");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nactive_provider = \"main\"\ncompaction_provider = \"cheap\"\nsubagent_provider = \"cheap\"\nvision_provider = \"cheap\"\n\n[ai.providers.main]\nbase_url = \"http://main/v1\"\nmodel = \"main-model\"\n\n[ai.providers.cheap]\nbase_url = \"http://cheap/v1\"\nmodel = \"cheap-model\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(!warnings.iter().any(|w| w.contains("compaction_provider")));
        assert!(!warnings.iter().any(|w| w.contains("subagent_provider")));
        assert!(!warnings.iter().any(|w| w.contains("vision_provider")));
        assert_eq!(config.ai.model, "main-model");
        let summary = config.ai.summary_config();
        let subagent = config.ai.subagent_config();
        let vision = config.ai.vision_config();
        assert_eq!(summary.model, "cheap-model");
        assert_eq!(summary.base_url, "http://cheap/v1");
        assert_eq!(subagent.model, "cheap-model");
        assert_eq!(subagent.base_url, "http://cheap/v1");
        assert_eq!(vision.model, "cheap-model");
        assert_eq!(config.ai.model, "main-model", "role clones only");

        std::fs::write(
            &path,
            "[ai]\ncompaction_provider = \"missing\"\nsubagent_provider = \"missing\"\nvision_provider = \"missing\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(config.ai.compaction_provider.is_empty());
        assert!(config.ai.subagent_provider.is_empty());
        assert!(config.ai.vision_provider.is_empty());
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("compaction_provider")
                    && warning.contains("missing")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("subagent_provider")
                    && warning.contains("missing")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("vision_provider") && warning.contains("missing")),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn model_capabilities_apply_context_window_reasoning_and_inputs() {
        let dir = config_dir("model-capabilities");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            r#"[ai]
active_provider = "main"
model = "top-model"
max_context_tokens = 32000
max_output_tokens = 2048

[ai.model_configs."top-model"]
context_window = 1048576
max_output_tokens = 65536
reasoning = true
input = ["text", "Image", "audio"]

[ai.providers.main]
base_url = "http://main/v1"
model = "main-model"

[ai.providers.main.model_configs."main-model"]
context_window = 200000
input = ["text", "image"]
"#,
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("audio") && warning.contains("model")),
            "{warnings:?}"
        );
        assert_eq!(config.ai.model, "main-model");
        let model = config.ai.model_config().expect("provider model entry");
        assert_eq!(model.context_window, 200_000);
        assert_eq!(
            model.input,
            vec!["text".to_string(), "image".to_string()],
            "unknown modalities are dropped"
        );
        assert_eq!(config.ai.context_limit(), 200_000);
        assert_eq!(
            config.ai.model_output_limit(),
            2_048,
            "the provider default applies when the model sets no cap"
        );
        assert!(!config.ai.reasoning_enabled());
        assert!(config.ai.accepts_image_input());

        let top = config
            .ai
            .model_configs
            .get("top-model")
            .expect("top-level entry");
        assert_eq!(top.context_window, 1_048_576);
        assert_eq!(top.max_output_tokens, 65_536);
        assert!(top.reasoning);
        assert_eq!(top.input, vec!["text".to_string(), "image".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_text_only_model_rejects_image_input() {
        let mut config = AiConfig {
            model: "text-only".to_string(),
            ..AiConfig::default()
        };
        config.model_configs.insert(
            "text-only".to_string(),
            ModelConfig {
                input: vec!["text".to_string()],
                ..Default::default()
            },
        );
        assert!(!config.accepts_image_input());
        assert_eq!(config.context_limit(), config.max_context_tokens);
        assert_eq!(config.model_output_limit(), config.max_output_tokens);
    }

    #[test]
    fn fallback_providers_are_trimmed_deduplicated_and_known() {
        let dir = config_dir("fallback");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nactive_provider = \"a\"\nfallback_providers = [\"b\", \"b\", \"missing\", \" \"]\n\n[ai.providers.a]\nbase_url = \"http://a/v1\"\nmodel = \"a\"\n\n[ai.providers.b]\nbase_url = \"http://b/v1\"\nmodel = \"b\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.fallback_providers, vec!["b".to_string()]);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("missing") && warning.contains("fallback")),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn api_format_and_subagent_limits_are_validated() {
        let dir = config_dir("dialect");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\napi_format = \"wat\"\nmax_output_tokens = 0\nsubagent_max_rounds = 99\nsubagent_max_tokens = 2000000000\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.api_format, "openai");
        assert_eq!(config.ai.max_output_tokens, 1);
        assert_eq!(config.ai.subagent_max_rounds, 32);
        assert_eq!(config.ai.subagent_max_tokens, 1_000_000_000);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("api_format")),
            "{warnings:?}"
        );

        std::fs::write(
            &path,
            "[ai]\napi_format = \"anthropic\"\nmax_output_tokens = 2048\nsubagent_max_rounds = 3\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.api_format, "anthropic");
        assert_eq!(config.ai.max_output_tokens, 2_048);
        assert_eq!(config.ai.subagent_max_rounds, 3);
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.contains("api_format"))
        );

        std::fs::write(&path, "[ai]\napi_format = \"responses\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.api_format, "responses");
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.contains("api_format"))
        );

        std::fs::write(&path, "[ai]\nidle_compact = true\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert!(config.ai.idle_compact);
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.contains("idle_compact")),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_value_names_the_entry_and_line() {
        let dir = config_dir("value");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = \"wide\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains(&format!("{}:2:", path.display())),
            "warning must name the entry line: {warnings:?}"
        );
        assert!(warnings[0].contains("tab_size"), "{warnings:?}");
        assert_eq!(config.editor.tab_size, 4, "section falls back to defaults");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_binding_points_at_the_nested_entry() {
        let dir = config_dir("binding");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[keys.global]\nsave = 3\n").expect("write");
        let (_, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains(&format!("{}:2:", path.display())),
            "warning must name the nested entry: {warnings:?}"
        );
        assert!(warnings[0].contains("save"), "{warnings:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_key_sections_do_not_reset_bindings() {
        let dir = config_dir("keys");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[keys]\npreset = \"safe\"\n\n[keys.bogus]\nsave = \"ctrl+s\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("bogus"), "{warnings:?}");
        assert_eq!(config.keys.preset.as_deref(), Some("safe"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn known_key_lists_cover_every_config_field() {
        let value = toml::Value::try_from(AppConfig::default()).expect("serialize");
        let sections = [
            ("editor", EDITOR_KEYS),
            ("explorer", EXPLORER_KEYS),
            ("appearance", APPEARANCE_KEYS),
            ("terminal", TERMINAL_KEYS),
            ("keys", KEYS_KEYS),
        ];
        for (name, known) in sections {
            let table = value
                .get(name)
                .and_then(toml::Value::as_table)
                .unwrap_or_else(|| panic!("missing [{name}]"));
            for key in table.keys() {
                assert!(
                    known.contains(&key.as_str()),
                    "[{name}] {key} is not listed"
                );
            }
        }
    }

    #[test]
    fn managed_lsp_entries_merge_without_overriding_explicit_config() {
        let mut config = AppConfig::default();
        config.lsp.servers.insert(
            "rust".to_string(),
            LspServerConfig {
                command: "explicit-rust".to_string(),
                ..LspServerConfig::default()
            },
        );
        let mut managed = LspConfig::default();
        managed.servers.insert(
            "rust".to_string(),
            LspServerConfig {
                command: "managed-rust".to_string(),
                ..LspServerConfig::default()
            },
        );
        managed.servers.insert(
            "python".to_string(),
            LspServerConfig {
                command: "managed-python".to_string(),
                ..LspServerConfig::default()
            },
        );
        merge_lsp_config(&mut config, managed);
        assert_eq!(config.lsp.servers["rust"].command, "explicit-rust");
        assert_eq!(config.lsp.servers["python"].command, "managed-python");
    }

    #[test]
    fn filenames_support_prefix_and_suffix_patterns() {
        assert!(filename_matches("Dockerfile", "dockerfile"));
        assert!(filename_matches("Dockerfile.*", "Dockerfile.dev"));
        assert!(filename_matches("*.Dockerfile", "app.Dockerfile"));
        assert!(filename_matches("Containerfile", "containerfile"));
        assert!(!filename_matches("Dockerfile.*", "DockerfileX"));
    }

    #[test]
    fn mcp_recent_config_round_trips() {
        let recent = BTreeMap::from([
            (
                "filesystem".to_string(),
                vec!["read_text_file".to_string(), "list_directory".to_string()],
            ),
            ("git".to_string(), vec!["git_status".to_string()]),
        ]);
        let text = render_mcp_recent(&recent);
        let file: McpRecentFile = toml::from_str(&text).expect("parse");
        assert_eq!(file.servers, recent);
    }

    #[test]
    fn mcp_trust_config_round_trips() {
        let trusted: HashSet<String> = ["hash-b".to_string(), "hash-a".to_string()].into();
        let text = render_mcp_trust(&trusted);
        let file: McpTrustFile = toml::from_str(&text).expect("parse");
        assert_eq!(file.trusted.into_iter().collect::<HashSet<_>>(), trusted);
    }

    #[test]
    fn managed_lsp_config_round_trips() {
        let mut config = LspConfig::default();
        config.servers.insert(
            "dockerfile".to_string(),
            LspServerConfig {
                command: "/tmp/docker-langserver".to_string(),
                args: vec!["--stdio".to_string()],
                extensions: vec!["dockerfile".to_string()],
                filenames: vec!["Dockerfile".to_string()],
            },
        );
        let text = toml::to_string(&config).expect("serialize");
        let restored: LspConfig = toml::from_str(&text).expect("parse");
        assert_eq!(restored, config);
    }

    #[test]
    fn an_active_provider_overrides_the_top_level_ai_settings() {
        let dir = config_dir("provider");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nmodel = \"legacy\"\nactive_provider = \"openrouter\"\n\
             [ai.providers.openrouter]\nbase_url = \"https://example.test/v1\"\n\
             model = \"or-model\"\napi_key_env = \"OR_KEY\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.ai.base_url, "https://example.test/v1");
        assert_eq!(config.ai.model, "or-model");
        assert_eq!(config.ai.api_key_env, "OR_KEY");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unknown_active_provider_is_reported_and_ignored() {
        let dir = config_dir("provider-missing");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[ai]\nmodel = \"legacy\"\nactive_provider = \"nope\"\n",
        )
        .expect("write");
        let (config, warnings) = load_from(&path);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("active_provider")),
            "{warnings:?}"
        );
        assert_eq!(config.ai.model, "legacy");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[cfg(unix)]
    fn editor_writes_to_the_config_file_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = config_dir("config-mode");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[ai]\nmodel = \"m\"\n").expect("write");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        persist_active_provider_at(&path, "p").expect("provider");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "provider write must be owner-only");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        persist_theme_at(&path, "monokai").expect("theme");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "theme write must be owner-only");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn persisting_a_provider_updates_or_creates_the_ai_table() {
        let dir = config_dir("provider-persist");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[editor]\ntab_size = 4\n\n[ai]\nmodel = \"m\"\n").expect("write");

        persist_active_provider_at(&path, "alpha").expect("persist");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("active_provider = \"alpha\""), "{text}");
        assert!(
            text.contains("model = \"m\"") && text.contains("[editor]"),
            "{text}"
        );

        persist_active_provider_at(&path, "beta").expect("replace");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text.matches("active_provider").count(), 1, "{text}");
        assert!(text.contains("active_provider = \"beta\""), "{text}");

        let fresh = dir.join("fresh.toml");
        persist_active_provider_at(&fresh, "gamma").expect("create");
        let text = std::fs::read_to_string(&fresh).expect("read");
        assert!(
            text.contains("[ai]") && text.contains("active_provider = \"gamma\""),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[cfg(unix)]
    fn the_config_directory_is_created_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("i3-cfgdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        create_private_dir(&dir);
        let mode = std::fs::metadata(&dir)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    #[cfg(unix)]
    fn a_plaintext_api_key_in_a_shared_config_is_reported() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("i3-cfg-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[ai]\napi_key = \"sk-test\"\n").expect("write");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        let (config, warnings) = load_from(&path);
        assert_eq!(config.ai.api_key, "sk-test");
        assert!(
            warnings.iter().any(|warning| warning.contains("api_key")),
            "{warnings:?}"
        );

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let (_, warnings) = load_from(&path);
        assert!(
            !warnings.iter().any(|warning| warning.contains("api_key")),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_section_is_reported() {
        let dir = config_dir("section");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[bogus]\nvalue = 1\n\n[editor]\ntab_size = 2\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("bogus"), "{warnings:?}");
        assert_eq!(config.editor.tab_size, 2, "known sections still load");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    #[test]
    fn scrollback_is_clamped_and_shell_is_kept() {
        let dir = std::env::temp_dir().join(format!("i3-terminal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("config.toml");

        std::fs::write(&path, "[terminal]\nscrollback = 1\nshell = \"/bin/sh\"\n").expect("write");
        let (config, warnings) = load_from(&path);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.terminal.scrollback, 100);
        assert_eq!(config.terminal.shell.as_deref(), Some("/bin/sh"));

        std::fs::write(&path, "[terminal]\nscrollback = 9999999\n").expect("write");
        let (config, _) = load_from(&path);
        assert_eq!(config.terminal.scrollback, 100_000);
        assert_eq!(config.terminal.shell, None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
