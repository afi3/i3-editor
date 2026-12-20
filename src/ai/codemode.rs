//! Resumable Lua composition for the AI harness (`native/code`).
//!
//! The model gets one tool and writes a Lua script whose capabilities are the
//! native, host-answered, MCP, LSP, git, verify, subagent, and configured
//! snippet tools, including read-only MCP resource and prompt lookups. There is
//! no `io`, `os`, `package`, shell, or network access. An instruction hook
//! bounds wall-clock time, and a tool call cap plus a memory limit bound
//! runaway scripts.
//!
//! An execution is resumable. A write that the host policy does not allow yet
//! stops the pass and records a [`Pending`] action; approving it re-runs the
//! same script, replaying every recorded tool result and `codemode.step` value
//! instead of repeating side effects. A replayed call must have the same tool,
//! target, and arguments, otherwise the execution fails with a divergence.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::native;

/// Read-only tools a script may call.
pub const TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "search",
    "read_output",
    "git_status",
    "git_diff",
    "git_log",
    "memory_read",
];

/// Write tools a script may call after the host policy approves the target.
pub const WRITE_TOOLS: &[&str] = &["write_file", "edit_file"];

/// Native tools the host thread answers during a pass; they touch no file
/// content, so a pass does not record them as file writes.
pub const HOST_READS: &[&str] = &[
    "todo",
    "lsp_diagnostics",
    "lsp_hover",
    "lsp_definition",
    "lsp_references",
    "lsp_declaration",
    "lsp_type_definition",
    "lsp_implementation",
    "lsp_symbols",
    "lsp_workspace_symbols",
    "lsp_code_actions",
    "lsp_workspace_diagnostics",
    "mcp_resources",
    "mcp_resource",
    "mcp_resource_templates",
    "mcp_prompts",
    "mcp_prompt",
];

/// Host-answered read tools that wait on an MCP server reply.
pub fn is_mcp_resource(tool: &str) -> bool {
    matches!(
        tool,
        "mcp_resources" | "mcp_resource" | "mcp_resource_templates" | "mcp_prompts" | "mcp_prompt"
    )
}

/// Host reads that wait on an LSP reply instead of answering synchronously.
pub fn is_lsp_read(tool: &str) -> bool {
    matches!(
        tool,
        "lsp_hover"
            | "lsp_definition"
            | "lsp_references"
            | "lsp_declaration"
            | "lsp_type_definition"
            | "lsp_implementation"
            | "lsp_symbols"
            | "lsp_workspace_symbols"
            | "lsp_code_actions"
            | "lsp_workspace_diagnostics"
    )
}

/// Host-answered tools that wait on an LSP reply instead of answering synchronously.
pub fn is_lsp_tool(tool: &str) -> bool {
    is_lsp_read(tool) || tool == "lsp_apply_code_action"
}

/// Host-answered tools whose effects need the same approval as a file write.
pub const HOST_WRITES: &[&str] = &[
    "git_stage",
    "git_unstage",
    "git_commit",
    "memory_write",
    "lsp_apply_code_action",
    "task",
    "tasks",
];

const PAUSE: &str = "codemode: paused for approval";
const TIME_BUDGET: Duration = Duration::from_secs(5);
const MAX_TOOL_CALLS: usize = 128;
const MAX_WRITES: usize = 16;
const MAX_CODE_BYTES: usize = 64 * 1024;
const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOG_LINES: usize = 200;
const INSTRUCTIONS_PER_HOOK: u32 = 10_000;
const MAX_TABLE_DEPTH: usize = 16;

/// Side effects a pass produced, applied by the host after each pass.
#[derive(Default)]
pub struct Effects {
    /// One entry per applied write, in call order.
    pub undo: Vec<native::UndoState>,
    /// Files whose open buffers must be reloaded.
    pub reload: Vec<PathBuf>,
    /// Diffs shown in the transcript, one per applied write.
    pub previews: Vec<String>,
    /// Human-readable `tool path` lines, one per applied write.
    pub writes: Vec<String>,
    /// `(raw path, after snapshot)` per applied write, in call order.
    pub applied: Vec<(String, String)>,
}

/// Result of one pass over a script.
#[derive(Debug)]
pub enum Outcome {
    Done(String),
    Paused(Pending),
    Failed(String),
}

/// Host decision for a write call.
#[derive(Clone, Debug)]
pub enum Permission {
    Allow,
    Ask,
    Deny(String),
}

/// A write waiting for the user's approval.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pending {
    /// `native` or an MCP server name.
    #[serde(default = "native_server")]
    pub server: String,
    /// The tool name inside `server`; the sandbox key is `server__tool` for MCP.
    pub tool: String,
    pub target: String,
    pub arguments: Json,
    /// Capability reported by an MCP server; empty for native tools.
    #[serde(default)]
    capability: String,
    call: String,
}

fn native_server() -> String {
    crate::native::SERVER.to_string()
}

impl Pending {
    pub fn capability(&self) -> &str {
        if self.capability.is_empty() {
            native::capability(&self.tool)
        } else {
            &self.capability
        }
    }

    /// Sandbox key this pending action was recorded under.
    fn api(&self) -> String {
        if self.server == crate::native::SERVER {
            self.tool.clone()
        } else {
            format!("{}__{}", self.server, self.tool)
        }
    }
}

/// Who started an execution: the model's `native/code` call or a user command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    #[default]
    Model,
    User,
}

/// Durable state for one `native/code` execution across passes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Execution {
    pub id: String,
    pub code: String,
    pub paused: Option<Pending>,
    #[serde(default)]
    pub origin: Origin,
    steps: Vec<Step>,
    values: Vec<StepValue>,
    writes: usize,
    /// Calls that ran, excluding replayed ones.
    #[serde(default)]
    calls: usize,
    /// Of those calls, the ones that went to an MCP server.
    #[serde(default)]
    mcp_calls: usize,
    /// Time spent running Lua across passes.
    #[serde(default)]
    elapsed_ms: u64,
    /// Applied writes so the host can offer a rollback.
    #[serde(skip)]
    pub applied: Vec<(String, String)>,
}

impl Execution {
    pub fn new(id: impl Into<String>, code: impl Into<String>) -> Self {
        Self::with_origin(id, code, Origin::Model)
    }

    pub fn user(id: impl Into<String>, code: impl Into<String>) -> Self {
        Self::with_origin(id, code, Origin::User)
    }

    fn with_origin(id: impl Into<String>, code: impl Into<String>, origin: Origin) -> Self {
        Self {
            id: id.into(),
            code: code.into(),
            paused: None,
            origin,
            steps: Vec::new(),
            values: Vec::new(),
            writes: 0,
            calls: 0,
            mcp_calls: 0,
            elapsed_ms: 0,
            applied: Vec::new(),
        }
    }

    /// Writes the last pass applied, including host and MCP writes.
    pub fn writes(&self) -> usize {
        self.writes
    }

    /// Calls that ran across passes, excluding replayed ones.
    pub fn calls(&self) -> usize {
        self.calls
    }

    /// Of those calls, the ones that went to an MCP server.
    pub fn mcp_calls(&self) -> usize {
        self.mcp_calls
    }

    /// Lua run time across passes, without time spent paused.
    pub fn millis(&self) -> u64 {
        self.elapsed_ms
    }
}

/// One finished code-mode execution kept for the history and re-run commands.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeHistoryEntry {
    pub status: String,
    pub writes: usize,
    /// Calls that ran, excluding replayed ones.
    #[serde(default)]
    pub calls: usize,
    /// Of those calls, the ones that went to an MCP server.
    #[serde(default)]
    pub mcp_calls: usize,
    /// Lua run time in milliseconds, without time spent paused.
    #[serde(default)]
    pub millis: u64,
    /// Epoch seconds.
    pub at: u64,
    pub code: String,
    pub origin: Origin,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Step {
    tool: String,
    target: String,
    call: String,
    result: Recorded,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Recorded {
    Ok(String),
    Err(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StepValue {
    name: String,
    value: Json,
}

/// Per-pass state. Everything a replay needs is copied in at pass start and the
/// new entries are merged back when the pass ends, even if it failed or paused.
#[derive(Default)]
struct PassLog {
    steps: Vec<Step>,
    values: Vec<StepValue>,
    step_cursor: usize,
    value_cursor: usize,
    fresh_steps: Vec<Step>,
    fresh_values: Vec<StepValue>,
    pending: Option<Pending>,
    paused: bool,
    failed: Option<String>,
    expected: Option<Pending>,
    writes: usize,
    calls: usize,
    mcp_calls: usize,
    /// Tool calls inside `codemode.step` run once with the step and are not
    /// logged separately; a replayed step skips them.
    in_step: bool,
}

/// Answers a host-answered tool call; the worker waits for the result.
pub type HostCall<'a> = dyn Fn(&str, &Json) -> Result<String, String> + 'a;

/// Calls one MCP tool; the worker waits for the result.
pub type McpCall<'a> = dyn Fn(&str, &str, &Json) -> Result<String, String> + 'a;

/// Runs several MCP calls at once and returns their results in order.
pub type McpBatch<'a> = dyn Fn(&[(String, String, Json)]) -> Vec<Result<String, String>> + 'a;

/// One sandbox call that ran in this pass, for the audit log.
pub struct CallRecord<'a> {
    /// API name, for example `read_file` or `mock__peek`.
    pub tool: &'a str,
    /// Path the call names, or an empty string for a call without one.
    pub target: &'a str,
    pub ok: bool,
    pub detail: Option<&'a str>,
}

/// Receives one record per executed call. A replayed call is not reported
/// because it does not run again.
pub type Audit<'a> = dyn Fn(&CallRecord<'_>) + 'a;

/// One MCP tool offered to a pass, named `server__tool`.
#[derive(Clone, Debug)]
pub struct McpTool {
    pub server: String,
    pub tool: String,
    pub description: String,
    pub schema: Json,
    /// `read-only`, `write`, or `destructive`, as the server annotated it.
    pub capability: String,
}

/// One write call asking the host thread for a decision.
pub struct WriteRequest<'a> {
    pub server: &'a str,
    pub tool: &'a str,
    pub capability: &'a str,
    pub target: &'a str,
    pub arguments: &'a Json,
}

/// Host decision for one write call.
pub type Policy<'a> = dyn Fn(&WriteRequest) -> Permission + 'a;

impl McpTool {
    pub fn api(&self) -> String {
        format!("{}__{}", self.server, self.tool)
    }
}

/// One read tool registered in the sandbox.
struct ReadTool {
    api: String,
    source: ReadSource,
}

#[derive(Clone)]
enum ReadSource {
    Native,
    Host,
    Mcp { server: String, tool: String },
}

/// One write tool registered in the sandbox.
struct WriteCall {
    api: String,
    server: String,
    tool: String,
    capability: &'static str,
    kind: WriteKind,
}

impl WriteCall {
    fn native(name: &str, kind: WriteKind) -> Self {
        Self {
            api: name.to_string(),
            server: crate::native::SERVER.to_string(),
            tool: name.to_string(),
            capability: native::capability(name),
            kind,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteKind {
    File,
    Host,
    Mcp,
}

/// MCP capabilities that reach the write path; anything unexpected asks.
fn mcp_capability(value: &str) -> &'static str {
    match value {
        "destructive" => "destructive",
        _ => "write",
    }
}

/// Host callbacks for one pass.
pub struct Frontend<'a> {
    pub policy: &'a Policy<'a>,
    /// Answers host-answered tools (`HOST_READS`/`HOST_WRITES`); `None` denies.
    pub host: Option<&'a HostCall<'a>>,
    /// MCP tools this pass may call; read-only ones run without a decision.
    pub mcp: &'a [McpTool],
    /// Configured verification command names for `tools.verify`.
    pub verify: &'a [String],
    pub mcp_call: Option<&'a McpCall<'a>>,
    /// Runs the MCP calls of `codemode.join` at once; `None` reports them unavailable.
    pub mcp_batch: Option<&'a McpBatch<'a>>,
    /// When set, print lines are streamed to the host and left out of the result.
    pub log: Option<&'a dyn Fn(&str)>,
    /// When set, every executed call is reported here.
    pub audit: Option<&'a Audit<'a>>,
    pub cancel: Arc<AtomicBool>,
}

struct Pass<'a> {
    root: &'a Path,
    git: &'a str,
    dirty: &'a [PathBuf],
    preview_chars: usize,
    policy: &'a Policy<'a>,
    host: Option<&'a HostCall<'a>>,
    mcp: &'a [McpTool],
    verify: &'a [String],
    mcp_call: Option<&'a McpCall<'a>>,
    mcp_batch: Option<&'a McpBatch<'a>>,
    stream: Option<&'a dyn Fn(&str)>,
    audit: Option<&'a Audit<'a>>,
    cancel: Arc<AtomicBool>,
    /// Extended by the time a tool call blocks, so tool waits do not consume
    /// the Lua run budget.
    deadline: Rc<Cell<Instant>>,
    log: &'a Rc<RefCell<PassLog>>,
    effects: &'a Rc<RefCell<Effects>>,
    snippets: &'a Snippets,
}

/// Run one pass over `exec`. `approve_pending` marks the action from the last
/// pause as approved by the user for this call only.
#[cfg(test)]
pub fn run(
    exec: &mut Execution,
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    preview_chars: usize,
    policy: &dyn Fn(&WriteRequest) -> Permission,
    approve_pending: bool,
) -> (Outcome, Effects) {
    let frontend = Frontend {
        policy,
        host: None,
        mcp: &[],
        verify: &[],
        mcp_call: None,
        mcp_batch: None,
        log: None,
        audit: None,
        cancel: Arc::new(AtomicBool::new(false)),
    };
    run_with(
        exec,
        root,
        git,
        dirty,
        preview_chars,
        &frontend,
        approve_pending,
    )
}

pub fn run_with(
    exec: &mut Execution,
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    preview_chars: usize,
    frontend: &Frontend,
    approve_pending: bool,
) -> (Outcome, Effects) {
    let effects = Rc::new(RefCell::new(Effects::default()));
    let log = Rc::new(RefCell::new(PassLog {
        steps: exec.steps.clone(),
        values: exec.values.clone(),
        step_cursor: 0,
        value_cursor: 0,
        fresh_steps: Vec::new(),
        fresh_values: Vec::new(),
        pending: None,
        paused: false,
        failed: None,
        expected: if approve_pending {
            exec.paused.clone()
        } else {
            None
        },
        writes: exec.writes,
        calls: exec.calls,
        mcp_calls: exec.mcp_calls,
        in_step: false,
    }));
    let snippets = load_snippets(root);
    let deadline = Rc::new(Cell::new(Instant::now() + TIME_BUDGET));
    let pass = Pass {
        root,
        git,
        dirty,
        preview_chars,
        policy: frontend.policy,
        host: frontend.host,
        mcp: frontend.mcp,
        verify: frontend.verify,
        mcp_call: frontend.mcp_call,
        mcp_batch: frontend.mcp_batch,
        stream: frontend.log,
        audit: frontend.audit,
        cancel: Arc::clone(&frontend.cancel),
        deadline,
        log: &log,
        effects: &effects,
        snippets: &snippets,
    };
    let started = Instant::now();
    let result = execute_pass(&exec.code, &pass);
    let elapsed = started.elapsed().as_millis() as u64;

    let log = match Rc::try_unwrap(log) {
        Ok(log) => log.into_inner(),
        Err(shared) => std::mem::take(&mut *shared.borrow_mut()),
    };
    exec.steps.extend(log.fresh_steps);
    exec.values.extend(log.fresh_values);
    exec.writes = log.writes;
    exec.calls = log.calls;
    exec.mcp_calls = log.mcp_calls;
    exec.elapsed_ms = exec.elapsed_ms.saturating_add(elapsed);
    exec.paused = log.pending;
    let outcome = if let Some(error) = log.failed {
        Outcome::Failed(error)
    } else if let Some(pending) = exec.paused.clone() {
        Outcome::Paused(pending)
    } else {
        match result {
            Ok(text) => Outcome::Done(text),
            Err(error) => Outcome::Failed(error),
        }
    };

    let effects = match Rc::try_unwrap(effects) {
        Ok(effects) => effects.into_inner(),
        Err(shared) => std::mem::take(&mut *shared.borrow_mut()),
    };
    (outcome, effects)
}

fn execute_pass(code: &str, pass: &Pass) -> Result<String, String> {
    if code.trim().is_empty() {
        return Err("code is empty".to_string());
    }
    if code.len() > MAX_CODE_BYTES {
        return Err(format!("code is larger than {MAX_CODE_BYTES} bytes"));
    }

    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE,
        LuaOptions::default(),
    )
    .map_err(lua_error)?;
    lua.set_memory_limit(MAX_MEMORY_BYTES).map_err(lua_error)?;
    let globals = lua.globals();
    for name in ["load", "loadfile", "dofile"] {
        globals.set(name, Value::Nil).map_err(lua_error)?;
    }

    let logs = Rc::new(RefCell::new(Vec::new()));

    let hook_deadline = Rc::clone(&pass.deadline);
    let hook_cancel = Arc::clone(&pass.cancel);
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(INSTRUCTIONS_PER_HOOK),
        move |_, _| {
            if hook_cancel.load(Ordering::Relaxed) {
                Err(mlua::Error::runtime("script cancelled"))
            } else if Instant::now() >= hook_deadline.get() {
                Err(mlua::Error::runtime("script time budget exceeded"))
            } else {
                Ok(VmState::Continue)
            }
        },
    )
    .map_err(lua_error)?;

    let dirty: Rc<Vec<PathBuf>> = Rc::new(pass.dirty.to_vec());
    let calls = Rc::new(Cell::new(0usize));
    let value = lua.scope(|scope| {
        let sink = Rc::clone(&logs);
        let print = scope.create_function(move |lua, args: mlua::Variadic<Value>| {
            let mut parts = Vec::new();
            for value in args {
                let text = match lua.coerce_string(value)? {
                    Some(text) => text.to_string_lossy(),
                    None => "<table>".to_string(),
                };
                parts.push(text);
            }
            let line = parts.join("\t");
            if let Some(stream) = pass.stream {
                stream(&line);
            } else {
                let mut lines = sink.borrow_mut();
                if lines.len() < MAX_LOG_LINES {
                    lines.push(line);
                }
            }
            Ok(())
        })?;
        globals.set("print", print)?;
        let tools = lua.create_table()?;
        let mut read_tools: Vec<ReadTool> = TOOLS
            .iter()
            .map(|name| ReadTool {
                api: (*name).to_string(),
                source: ReadSource::Native,
            })
            .chain(HOST_READS.iter().map(|name| ReadTool {
                api: (*name).to_string(),
                source: ReadSource::Host,
            }))
            .collect();
        for entry in pass
            .mcp
            .iter()
            .filter(|entry| entry.capability == "read-only")
        {
            read_tools.push(ReadTool {
                api: entry.api(),
                source: ReadSource::Mcp {
                    server: entry.server.clone(),
                    tool: entry.tool.clone(),
                },
            });
        }
        for entry in read_tools {
            let tool_root = pass.root;
            let tool_git = pass.git;
            let tool_dirty = Rc::clone(&dirty);
            let tool_calls = Rc::clone(&calls);
            let tool_log = Rc::clone(pass.log);
            let tool_host = pass.host;
            let tool_mcp = pass.mcp_call;
            let tool_audit = pass.audit;
            let tool_deadline = Rc::clone(&pass.deadline);
            let key = entry.api.clone();
            let tool_api = entry.api;
            let source = entry.source;
            let call = scope.create_function(move |_, arguments: Value| {
                let name = tool_api.as_str();
                charge(&tool_calls)?;
                if tool_log.borrow().paused {
                    return Err(mlua::Error::runtime(PAUSE));
                }
                let arguments = tool_arguments(name, arguments).map_err(mlua::Error::runtime)?;
                let target = path_argument(&arguments);
                let call = canonical(&arguments);
                if !tool_log.borrow().in_step
                    && let Some(result) = {
                        let mut log = tool_log.borrow_mut();
                        replay(&mut log, name, &target, &call)
                    }
                {
                    return result.map_err(mlua::Error::runtime);
                }
                let tool_started = Instant::now();
                let result = match &source {
                    ReadSource::Native => {
                        call_tool(name, tool_root, tool_git, &tool_dirty, &arguments)
                    }
                    ReadSource::Host => match tool_host {
                        Some(host) => host(name, &arguments),
                        None => Err(format!("{name} is not available in this pass")),
                    },
                    ReadSource::Mcp { server, tool } => match tool_mcp {
                        Some(mcp) => mcp(server, tool, &arguments),
                        None => Err(format!("{name} is not available in this pass")),
                    },
                };
                tool_deadline.set(tool_deadline.get() + tool_started.elapsed());
                if let Some(audit) = tool_audit {
                    audit(&CallRecord {
                        tool: name,
                        target: &target,
                        ok: result.is_ok(),
                        detail: result.as_ref().err().map(String::as_str),
                    });
                }
                {
                    let mut log = tool_log.borrow_mut();
                    log.calls += 1;
                    if matches!(&source, ReadSource::Mcp { .. }) {
                        log.mcp_calls += 1;
                    }
                }
                if tool_log.borrow().in_step {
                    return result.map_err(mlua::Error::runtime);
                }
                let mut log = tool_log.borrow_mut();
                log.fresh_steps.push(Step {
                    tool: name.to_string(),
                    target,
                    call,
                    result: record(&result),
                });
                result.map_err(mlua::Error::runtime)
            })?;
            tools.set(key, call)?;
        }
        let mut write_tools: Vec<WriteCall> = WRITE_TOOLS
            .iter()
            .map(|name| WriteCall::native(name, WriteKind::File))
            .chain(
                HOST_WRITES
                    .iter()
                    .map(|name| WriteCall::native(name, WriteKind::Host)),
            )
            .collect();
        if !pass.verify.is_empty() {
            write_tools.push(WriteCall {
                api: "verify".to_string(),
                server: native::SERVER.to_string(),
                tool: "verify".to_string(),
                capability: native::capability("verify"),
                kind: WriteKind::Host,
            });
        }
        for entry in pass
            .mcp
            .iter()
            .filter(|entry| entry.capability != "read-only")
        {
            write_tools.push(WriteCall {
                api: entry.api(),
                server: entry.server.clone(),
                tool: entry.tool.clone(),
                capability: mcp_capability(&entry.capability),
                kind: WriteKind::Mcp,
            });
        }
        for entry in write_tools {
            let tool_calls = Rc::clone(&calls);
            let WriteCall {
                api,
                server,
                tool,
                capability,
                kind,
            } = entry;
            let key = api.clone();
            let call = scope.create_function(move |_, arguments: Value| {
                charge(&tool_calls)?;
                if pass.log.borrow().paused {
                    return Err(mlua::Error::runtime(PAUSE));
                }
                let arguments = tool_arguments(&api, arguments).map_err(mlua::Error::runtime)?;
                if pass.log.borrow().in_step {
                    return Err(mlua::Error::runtime(
                        "writes are not allowed inside codemode.step",
                    ));
                }
                let target = if matches!(kind, WriteKind::Host) && tool == "memory_write" {
                    crate::ai::rules::MEMORY_FILE.to_string()
                } else {
                    path_argument(&arguments)
                };
                let call = canonical(&arguments);
                let step = WriteStep {
                    api: &api,
                    server: &server,
                    tool: &tool,
                    target: &target,
                    call: &call,
                };
                let tool_started = Instant::now();
                let (result, replayed) = match gate_write(pass, &step, capability, kind, &arguments)
                {
                    Ok(Some(replayed)) => (Ok(replayed), true),
                    Ok(None) => (execute_write(pass, &step, kind, &arguments), false),
                    Err(error) => (Err(error), false),
                };
                pass.deadline
                    .set(pass.deadline.get() + tool_started.elapsed());
                let paused = result.as_ref().is_err_and(|error| error == PAUSE);
                if !replayed && !paused {
                    if let Some(audit) = pass.audit {
                        audit(&CallRecord {
                            tool: &api,
                            target: &target,
                            ok: result.is_ok(),
                            detail: result.as_ref().err().map(String::as_str),
                        });
                    }
                    let mut log = pass.log.borrow_mut();
                    log.calls += 1;
                    if matches!(kind, WriteKind::Mcp) {
                        log.mcp_calls += 1;
                    }
                }
                result.map_err(mlua::Error::runtime)
            })?;
            tools.set(key, call)?;
        }
        globals.set("tools", tools)?;

        let codemode = lua.create_table()?;
        let step_log = Rc::clone(pass.log);
        let step = scope.create_function(move |lua, (name, function): (String, Function)| {
            if step_log.borrow().paused {
                return Err(mlua::Error::runtime(PAUSE));
            }
            let replayed = {
                let mut log = step_log.borrow_mut();
                if log.value_cursor < log.values.len() {
                    let recorded = &log.values[log.value_cursor];
                    if recorded.name != name {
                        let error = format!(
                            "replay divergence in codemode.step: recorded {}, now {name}",
                            recorded.name
                        );
                        log.failed = Some(error.clone());
                        Some(Err(error))
                    } else {
                        let value = recorded.value.clone();
                        log.value_cursor += 1;
                        Some(Ok(value))
                    }
                } else {
                    None
                }
            };
            if let Some(replayed) = replayed {
                return match replayed {
                    Ok(value) => json_to_value(lua, &value),
                    Err(error) => Err(mlua::Error::runtime(error)),
                };
            }
            step_log.borrow_mut().in_step = true;
            let value: mlua::Result<Value> = function.call(());
            step_log.borrow_mut().in_step = false;
            let value = value?;
            let json = value_to_json(value, 0).map_err(mlua::Error::runtime)?;
            let mut log = step_log.borrow_mut();
            log.fresh_values.push(StepValue {
                name,
                value: json.clone(),
            });
            json_to_value(lua, &json)
        })?;
        codemode.set("step", step)?;
        let snippet_source = pass.snippets;
        let depth = Rc::new(Cell::new(0usize));
        let run_snippet =
            scope.create_function(move |lua, (name, input): (String, Option<Value>)| {
                let Some(snippet) = snippet_source
                    .entries
                    .iter()
                    .find(|snippet| snippet.name == name)
                else {
                    return Err(mlua::Error::runtime(format!("unknown snippet '{name}'")));
                };
                if depth.get() >= MAX_SNIPPET_DEPTH {
                    return Err(mlua::Error::runtime(format!(
                        "snippet recursion limit reached ({MAX_SNIPPET_DEPTH})"
                    )));
                }
                let value: Value = lua
                    .load(snippet.source.as_str())
                    .set_name(snippet.name.clone())
                    .eval()
                    .map_err(|error| {
                        mlua::Error::runtime(format!(
                            "snippet '{}' failed to load: {error}",
                            snippet.name
                        ))
                    })?;
                let Value::Function(function) = value else {
                    return Err(mlua::Error::runtime(format!(
                        "snippet '{}' must return a function",
                        snippet.name
                    )));
                };
                depth.set(depth.get() + 1);
                let result: mlua::Result<Value> = function.call(input.unwrap_or(Value::Nil));
                depth.set(depth.get() - 1);
                result
            })?;
        codemode.set("run", run_snippet)?;
        let search_snippets = pass.snippets;
        let search_mcp = pass.mcp;
        let search_verify = pass.verify;
        let search = scope.create_function(move |lua, query: String| {
            json_to_value(
                lua,
                &search_value(&query, search_snippets, search_mcp, search_verify),
            )
        })?;
        codemode.set("search", search)?;
        let describe_snippets = pass.snippets;
        let describe_mcp = pass.mcp;
        let describe_verify = pass.verify;
        let describe = scope.create_function(move |lua, name: String| {
            match describe_value(&name, describe_snippets, describe_mcp, describe_verify) {
                Ok(value) => json_to_value(lua, &value),
                Err(error) => Err(mlua::Error::runtime(error)),
            }
        })?;
        codemode.set("describe", describe)?;
        let mut join_targets: std::collections::HashMap<String, JoinTarget> =
            std::collections::HashMap::new();
        for &name in TOOLS {
            join_targets.insert(name.to_string(), JoinTarget::Native);
        }
        for &name in HOST_READS {
            join_targets.insert(name.to_string(), JoinTarget::Host);
        }
        for tool in pass
            .mcp
            .iter()
            .filter(|tool| tool.capability == "read-only")
        {
            join_targets.insert(
                tool.api(),
                JoinTarget::Mcp {
                    server: tool.server.clone(),
                    tool: tool.tool.clone(),
                },
            );
        }
        let join_context = JoinContext {
            root: pass.root,
            git: pass.git,
            dirty: pass.dirty,
            host: pass.host,
            batch: pass.mcp_batch,
        };
        let join_log = Rc::clone(pass.log);
        let join_calls = Rc::clone(&calls);
        let join_audit = pass.audit;
        let join_deadline = Rc::clone(&pass.deadline);
        let join = scope.create_function(move |lua, requests: mlua::Table| {
            let items = join_items(&join_targets, &requests, &join_calls, &join_log)?;
            let results =
                join_execute(&items, &join_context, &join_log, join_audit, &join_deadline);
            let output = lua.create_table()?;
            for (index, result) in results.into_iter().enumerate() {
                let item = lua.create_table()?;
                match result {
                    Ok(value) => {
                        item.set("ok", true)?;
                        item.set("value", value)?;
                    }
                    Err(error) => {
                        item.set("ok", false)?;
                        item.set("error", error)?;
                    }
                }
                output.set(index + 1, item)?;
            }
            Ok(output)
        })?;
        codemode.set("join", join)?;
        globals.set("codemode", codemode)?;

        lua.load(code).set_name("codemode").eval::<Value>()
    });

    let result = value.map_err(lua_error);
    lua.remove_global_hook();
    if let Some(error) = pass.log.borrow().failed.clone() {
        return Err(error);
    }
    let value = result?;
    if pass.log.borrow().paused {
        return Err(PAUSE.to_string());
    }

    let mut text = if pass.stream.is_some() {
        String::new()
    } else {
        logs.borrow().join("\n")
    };
    let rendered = match value_to_json(value, 0)? {
        Json::Null => String::new(),
        Json::String(text) => text,
        other => serde_json::to_string_pretty(&other).unwrap_or_default(),
    };
    if !rendered.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&rendered);
    }
    if text.trim().is_empty() {
        return Ok("(no output)".to_string());
    }
    Ok(text)
}

impl Pending {
    fn matches(&self, tool: &str, target: &str, call: &str) -> bool {
        self.api() == tool && self.target == target && self.call == call
    }
}

fn replay(
    log: &mut PassLog,
    tool: &str,
    target: &str,
    call: &str,
) -> Option<Result<String, String>> {
    if log.step_cursor >= log.steps.len() {
        return None;
    }
    let step = &log.steps[log.step_cursor];
    if step.tool != tool || step.target != target || step.call != call {
        let error = format!(
            "replay divergence at step {}: recorded {} {}, now {} {}",
            log.step_cursor + 1,
            step.tool,
            step.target,
            tool,
            target
        );
        log.failed = Some(error.clone());
        return Some(Err(error));
    }
    let result = match &step.result {
        Recorded::Ok(text) => Ok(text.clone()),
        Recorded::Err(error) => Err(error.clone()),
    };
    log.step_cursor += 1;
    Some(result)
}

fn record(result: &Result<String, String>) -> Recorded {
    match result {
        Ok(text) => Recorded::Ok(text.clone()),
        Err(error) => Recorded::Err(error.clone()),
    }
}

fn canonical(arguments: &Json) -> String {
    serde_json::to_string(arguments).unwrap_or_default()
}

fn path_argument(arguments: &Json) -> String {
    arguments
        .get("path")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_string()
}

fn charge(calls: &Cell<usize>) -> mlua::Result<()> {
    if calls.get() >= MAX_TOOL_CALLS {
        return Err(mlua::Error::runtime(format!(
            "tool call limit reached ({MAX_TOOL_CALLS})"
        )));
    }
    calls.set(calls.get() + 1);
    Ok(())
}

struct JoinContext<'a> {
    root: &'a Path,
    git: &'a str,
    dirty: &'a [PathBuf],
    host: Option<&'a HostCall<'a>>,
    batch: Option<&'a McpBatch<'a>>,
}

#[derive(Clone)]
enum JoinTarget {
    Native,
    Host,
    Mcp { server: String, tool: String },
}

struct JoinItem {
    api: String,
    kind: JoinTarget,
    arguments: Json,
    target: String,
    call: String,
}

/// Parse the request list of `codemode.join`. Only read-only tools pass.
fn join_items(
    targets: &std::collections::HashMap<String, JoinTarget>,
    requests: &mlua::Table,
    calls: &Cell<usize>,
    log: &Rc<RefCell<PassLog>>,
) -> mlua::Result<Vec<JoinItem>> {
    let mut parsed = Vec::new();
    for entry in requests.sequence_values::<mlua::Table>() {
        let entry = entry?;
        let api: String = entry.get("tool")?;
        let arguments =
            tool_arguments(&api, entry.get::<Value>("arguments")?).map_err(mlua::Error::runtime)?;
        let Some(kind) = targets.get(&api) else {
            return Err(mlua::Error::runtime(format!(
                "codemode.join supports read-only tools; '{api}' is not one"
            )));
        };
        parsed.push((api, kind.clone(), arguments));
    }
    let mut items = Vec::with_capacity(parsed.len());
    for (api, kind, arguments) in parsed {
        charge(calls)?;
        if log.borrow().paused {
            return Err(mlua::Error::runtime(PAUSE));
        }
        let target = path_argument(&arguments);
        let call = canonical(&arguments);
        items.push(JoinItem {
            api,
            kind,
            arguments,
            target,
            call,
        });
    }
    Ok(items)
}

/// Replay the recorded part of a join and return the indexes that still run.
fn join_replay(
    items: &[JoinItem],
    log: &Rc<RefCell<PassLog>>,
) -> (Vec<Result<String, String>>, Vec<usize>) {
    let mut results = Vec::with_capacity(items.len());
    let mut pending = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let replayed = {
            let mut step_log = log.borrow_mut();
            if step_log.in_step {
                None
            } else {
                replay(&mut step_log, &item.api, &item.target, &item.call)
            }
        };
        match replayed {
            Some(result) => results.push(result),
            None => {
                results.push(Err(String::new()));
                pending.push(index);
            }
        }
    }
    (results, pending)
}

/// Send every pending MCP call from a join as one batch.
fn join_mcp_outcomes(
    items: &[JoinItem],
    pending: &[usize],
    context: &JoinContext,
) -> std::vec::IntoIter<Result<String, String>> {
    let mut calls = Vec::new();
    for &index in pending {
        let item = &items[index];
        if let JoinTarget::Mcp { server, tool } = &item.kind {
            calls.push((server.clone(), tool.clone(), item.arguments.clone()));
        }
    }
    if calls.is_empty() {
        return Vec::new().into_iter();
    }
    match context.batch {
        Some(run) => run(&calls),
        None => vec![Err("MCP is not available in this pass".to_string()); calls.len()],
    }
    .into_iter()
}

fn run_join_item(
    item: &JoinItem,
    context: &JoinContext,
    mcp_outcomes: &mut std::vec::IntoIter<Result<String, String>>,
) -> Result<String, String> {
    match &item.kind {
        JoinTarget::Mcp { .. } => mcp_outcomes
            .next()
            .unwrap_or_else(|| Err("MCP call returned no result".to_string())),
        JoinTarget::Native => call_tool(
            &item.api,
            context.root,
            context.git,
            context.dirty,
            &item.arguments,
        ),
        JoinTarget::Host => match context.host {
            Some(host) => host(&item.api, &item.arguments),
            None => Err(format!("{} is not available in this pass", item.api)),
        },
    }
}

fn record_join_result(
    item: &JoinItem,
    result: &Result<String, String>,
    log: &Rc<RefCell<PassLog>>,
    audit: Option<&Audit>,
) {
    let is_mcp = matches!(item.kind, JoinTarget::Mcp { .. });
    {
        let mut step_log = log.borrow_mut();
        step_log.calls += 1;
        if is_mcp {
            step_log.mcp_calls += 1;
        }
        if !step_log.in_step {
            step_log.fresh_steps.push(Step {
                tool: item.api.clone(),
                target: item.target.clone(),
                call: item.call.clone(),
                result: record(result),
            });
        }
    }
    if let Some(audit) = audit {
        audit(&CallRecord {
            tool: &item.api,
            target: &item.target,
            ok: result.is_ok(),
            detail: result.as_ref().err().map(String::as_str),
        });
    }
}

/// Replay recorded join results, then run the rest and record each outcome
/// in request order. MCP calls still go out as one batch.
fn join_execute(
    items: &[JoinItem],
    context: &JoinContext,
    log: &Rc<RefCell<PassLog>>,
    audit: Option<&Audit>,
    deadline: &Rc<Cell<Instant>>,
) -> Vec<Result<String, String>> {
    let (mut results, pending) = join_replay(items, log);
    if pending.is_empty() {
        return results;
    }
    let started = Instant::now();
    let mut mcp_outcomes = join_mcp_outcomes(items, &pending, context);
    for &index in &pending {
        let item = &items[index];
        let result = run_join_item(item, context, &mut mcp_outcomes);
        record_join_result(item, &result, log, audit);
        results[index] = result;
    }
    deadline.set(deadline.get() + started.elapsed());
    results
}

fn lua_error(error: mlua::Error) -> String {
    error.to_string()
}

/// A script hands tool arguments as a table; no arguments is an empty table.
fn tool_arguments(name: &str, value: Value) -> Result<Json, String> {
    match value {
        Value::Nil => Ok(Json::Object(Map::new())),
        Value::Table(table) => table_to_json(&table, 0),
        other => Err(format!(
            "{name}: arguments must be a table, got {}",
            other.type_name()
        )),
    }
}

fn call_tool(
    name: &str,
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    arguments: &Json,
) -> Result<String, String> {
    match name {
        "read_file" => {
            reject_dirty(root, arguments, dirty)?;
            native::read_file(root, arguments)
        }
        "list_dir" => native::list_dir(root, arguments),
        "search" => native::search(root, arguments),
        "read_output" => native::read_output(arguments),
        "git_status" => native::git_status(git, root),
        "git_diff" => native::git_diff(git, root, arguments),
        "git_log" => native::git_log(git, root, arguments),
        "memory_read" => native::memory_read(root),
        other => Err(format!("unknown tool {other}")),
    }
}

struct WriteOutcome {
    text: String,
    undo: native::UndoState,
    preview: String,
    path: Option<PathBuf>,
}

/// Identity of one write call, as the replay log records it.
struct WriteStep<'a> {
    api: &'a str,
    server: &'a str,
    tool: &'a str,
    target: &'a str,
    call: &'a str,
}

/// Replay a recorded result or ask the host before a write runs. `Ok(None)`
/// means the call may execute; `Ok(Some(text))` is a replayed result.
fn gate_write(
    pass: &Pass,
    step: &WriteStep,
    capability: &str,
    kind: WriteKind,
    arguments: &Json,
) -> Result<Option<String>, String> {
    if let Some(result) = {
        let mut log = pass.log.borrow_mut();
        replay(&mut log, step.api, step.target, step.call)
    } {
        return result.map(Some);
    }
    if matches!(kind, WriteKind::File) {
        reject_write_target(step.tool, pass.root, arguments, pass.dirty)?;
    } else if step.tool == "lsp_apply_code_action" {
        reject_dirty(pass.root, arguments, pass.dirty)?;
    }
    let approved = {
        let mut log = pass.log.borrow_mut();
        if log.writes >= MAX_WRITES {
            return Err(format!("write limit reached ({MAX_WRITES})"));
        }
        if log
            .expected
            .as_ref()
            .is_some_and(|pending| pending.matches(step.api, step.target, step.call))
        {
            log.expected = None;
            true
        } else {
            false
        }
    };
    let decision = if approved {
        Permission::Allow
    } else {
        (pass.policy)(&WriteRequest {
            server: step.server,
            tool: step.tool,
            capability,
            target: step.target,
            arguments,
        })
    };
    match decision {
        Permission::Allow => Ok(None),
        Permission::Ask => {
            let mut log = pass.log.borrow_mut();
            log.pending = Some(Pending {
                server: step.server.to_string(),
                tool: step.tool.to_string(),
                target: step.target.to_string(),
                arguments: arguments.clone(),
                capability: capability.to_string(),
                call: step.call.to_string(),
            });
            log.paused = true;
            Err(PAUSE.to_string())
        }
        Permission::Deny(reason) => {
            let mut log = pass.log.borrow_mut();
            log.fresh_steps.push(Step {
                tool: step.api.to_string(),
                target: step.target.to_string(),
                call: step.call.to_string(),
                result: Recorded::Err(reason.clone()),
            });
            Err(reason)
        }
    }
}

fn execute_write(
    pass: &Pass,
    step: &WriteStep,
    kind: WriteKind,
    arguments: &Json,
) -> Result<String, String> {
    match kind {
        WriteKind::Mcp => mcp_write(step, arguments, pass.mcp_call, pass.log, pass.effects),
        WriteKind::Host => host_write(
            step.api,
            step.target,
            step.call,
            arguments,
            pass.host,
            pass.log,
            pass.effects,
        ),
        WriteKind::File => file_write(pass, step, arguments),
    }
}

fn file_write(pass: &Pass, step: &WriteStep, arguments: &Json) -> Result<String, String> {
    match apply_write(step.tool, pass.root, pass.dirty, arguments) {
        Ok(write) => {
            let mut log = pass.log.borrow_mut();
            log.writes += 1;
            log.fresh_steps.push(Step {
                tool: step.api.to_string(),
                target: step.target.to_string(),
                call: step.call.to_string(),
                result: Recorded::Ok(write.text.clone()),
            });
            drop(log);
            let mut effects = pass.effects.borrow_mut();
            effects
                .previews
                .push(super::truncate_text(&write.preview, pass.preview_chars));
            effects.writes.push(format!("{} {}", step.api, step.target));
            effects
                .applied
                .push((write.undo.raw.clone(), native::snapshot(&write.undo.after)));
            effects.undo.push(write.undo);
            if let Some(path) = write.path {
                effects.reload.push(path);
            }
            Ok(write.text)
        }
        Err(error) => {
            let mut log = pass.log.borrow_mut();
            log.fresh_steps.push(Step {
                tool: step.api.to_string(),
                target: step.target.to_string(),
                call: step.call.to_string(),
                result: Recorded::Err(error.clone()),
            });
            Err(error)
        }
    }
}

/// Run an approved MCP write and record it like any other step. MCP servers
/// own their effects, so no file undo is produced.
fn mcp_write(
    step: &WriteStep,
    arguments: &Json,
    mcp: Option<&McpCall>,
    log: &Rc<RefCell<PassLog>>,
    effects: &Rc<RefCell<Effects>>,
) -> Result<String, String> {
    let result = match mcp {
        Some(mcp) => mcp(step.server, step.tool, arguments),
        None => Err(format!("{} is not available in this pass", step.api)),
    };
    let mut log = log.borrow_mut();
    log.fresh_steps.push(Step {
        tool: step.api.to_string(),
        target: step.target.to_string(),
        call: step.call.to_string(),
        result: match &result {
            Ok(text) => Recorded::Ok(text.clone()),
            Err(error) => Recorded::Err(error.clone()),
        },
    });
    if result.is_ok() {
        log.writes += 1;
    }
    drop(log);
    if result.is_ok() {
        let line = if step.target.is_empty() {
            format!("{}/{}", step.server, step.tool)
        } else {
            format!("{}/{} {}", step.server, step.tool, step.target)
        };
        effects.borrow_mut().writes.push(line);
    }
    result
}

/// Run an approved host-answered write and record it like any other step.
fn host_write(
    name: &str,
    target: &str,
    call: &str,
    arguments: &Json,
    host: Option<&HostCall>,
    log: &Rc<RefCell<PassLog>>,
    effects: &Rc<RefCell<Effects>>,
) -> Result<String, String> {
    let result = match host {
        Some(host) => host(name, arguments),
        None => Err(format!("{name} is not available in this pass")),
    };
    let mut log = log.borrow_mut();
    let step = Step {
        tool: name.to_string(),
        target: target.to_string(),
        call: call.to_string(),
        result: match &result {
            Ok(text) => Recorded::Ok(text.clone()),
            Err(error) => Recorded::Err(error.clone()),
        },
    };
    if result.is_ok() {
        log.writes += 1;
    }
    log.fresh_steps.push(step);
    drop(log);
    if result.is_ok() {
        let line = if target.is_empty() {
            name.to_string()
        } else {
            format!("{name} {target}")
        };
        effects.borrow_mut().writes.push(line);
    }
    result
}

fn apply_write(
    name: &str,
    root: &Path,
    dirty: &[PathBuf],
    arguments: &Json,
) -> Result<WriteOutcome, String> {
    let target = arguments
        .get("path")
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{name}: path must be a string"))?;
    reject_dirty(root, arguments, dirty)?;
    let preview = match name {
        "write_file" => native::preview_write(root, arguments)?,
        _ => native::preview_edit(root, arguments)?,
    };
    let (text, undo) = match name {
        "write_file" => native::write_with_undo(root, arguments)?,
        _ => native::edit_with_undo(root, arguments)?,
    };
    let path = native::resolve_path(root, target).ok();
    Ok(WriteOutcome {
        text,
        undo,
        preview,
        path,
    })
}

/// A host write touches no open buffer, so only file writes check dirtiness.
fn reject_write_target(
    name: &str,
    root: &Path,
    arguments: &Json,
    dirty: &[PathBuf],
) -> Result<(), String> {
    if HOST_WRITES.contains(&name) {
        return Ok(());
    }
    reject_dirty(root, arguments, dirty)
}

/// Match `native/read_file` and `native/write_file`, which refuse a buffer with
/// unsaved edits.
fn reject_dirty(root: &Path, arguments: &Json, dirty: &[PathBuf]) -> Result<(), String> {
    if dirty.is_empty() {
        return Ok(());
    }
    let Some(raw) = arguments.get("path").and_then(Json::as_str) else {
        return Ok(());
    };
    let Ok(path) = native::resolve_path(root, raw) else {
        return Ok(());
    };
    if dirty.iter().any(|open| same_file(open, &path)) {
        return Err("file has unsaved changes; save or reload it first".to_string());
    }
    Ok(())
}

fn same_file(open: &Path, target: &Path) -> bool {
    open == target
        || matches!(
            (std::fs::canonicalize(open), std::fs::canonicalize(target)),
            (Ok(open), Ok(target)) if open == target
        )
}

fn value_to_json(value: Value, depth: usize) -> Result<Json, String> {
    if depth > MAX_TABLE_DEPTH {
        return Err("table nesting is too deep".to_string());
    }
    match value {
        Value::Nil => Ok(Json::Null),
        Value::Boolean(value) => Ok(Json::Bool(value)),
        Value::Integer(value) => Ok(Json::Number(value.into())),
        Value::Number(value) => serde_json::Number::from_f64(value)
            .map(Json::Number)
            .ok_or_else(|| "number is not finite".to_string()),
        Value::String(value) => Ok(Json::String(value.to_string_lossy())),
        Value::Table(table) => table_to_json(&table, depth),
        other => Err(format!("cannot return a {}", other.type_name())),
    }
}

fn table_to_json(table: &Table, depth: usize) -> Result<Json, String> {
    let len = table.raw_len();
    if len > 0 {
        let mut items = Vec::with_capacity(len);
        for index in 1..=len {
            let value: Value = table.raw_get(index).map_err(lua_error)?;
            items.push(value_to_json(value, depth + 1)?);
        }
        return Ok(Json::Array(items));
    }
    let mut map = Map::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(lua_error)?;
        let key = match key {
            Value::String(key) => key.to_string_lossy(),
            Value::Integer(key) => key.to_string(),
            other => {
                return Err(format!(
                    "table keys must be strings, found {}",
                    other.type_name()
                ));
            }
        };
        map.insert(key, value_to_json(value, depth + 1)?);
    }
    Ok(Json::Object(map))
}

fn json_to_value(lua: &Lua, value: &Json) -> mlua::Result<Value> {
    Ok(match value {
        Json::Null => Value::Nil,
        Json::Bool(value) => Value::Boolean(*value),
        Json::Number(value) => match value.as_i64() {
            Some(value) => Value::Integer(value),
            None => Value::Number(value.as_f64().unwrap_or_default()),
        },
        Json::String(value) => Value::String(lua.create_string(value)?),
        Json::Array(items) => {
            let table = lua.create_table()?;
            for (index, item) in items.iter().enumerate() {
                table.set(index + 1, json_to_value(lua, item)?)?;
            }
            Value::Table(table)
        }
        Json::Object(map) => {
            let table = lua.create_table()?;
            for (key, item) in map {
                table.set(key.clone(), json_to_value(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// A named Lua snippet a script can call with `codemode.run(name, input)`.
#[derive(Clone, Debug)]
pub struct Snippet {
    pub name: String,
    pub description: Option<String>,
    pub input: Option<Json>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snippets {
    pub entries: Vec<Snippet>,
    pub skipped: Vec<String>,
}

/// Read the global and project snippet directories. A project snippet with the
/// same name replaces the global one.
pub fn load_snippets(root: &Path) -> Snippets {
    let mut dirs = Vec::new();
    if let Some(config) = crate::config::config_dir() {
        dirs.push(config.join("codemode"));
    }
    dirs.push(root.join(".i3-editor").join("codemode"));
    load_snippets_from(&dirs)
}

fn load_snippets_from(dirs: &[PathBuf]) -> Snippets {
    let mut snippets: BTreeMap<String, Snippet> = BTreeMap::new();
    let mut skipped = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if snippets.len() >= MAX_SNIPPETS {
                break;
            }
            if path.extension().and_then(|extension| extension.to_str()) != Some("lua") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if !valid_snippet_name(name) {
                skipped.push(format!("{} (invalid name)", path.display()));
                continue;
            }
            let source = match std::fs::read_to_string(&path) {
                Ok(source) => source,
                Err(error) => {
                    skipped.push(format!("{name} ({error})"));
                    continue;
                }
            };
            if source.len() > MAX_CODE_BYTES {
                skipped.push(format!("{name} (too large)"));
                continue;
            }
            snippets.insert(
                name.to_string(),
                Snippet {
                    name: name.to_string(),
                    description: snippet_description(&source),
                    input: snippet_input(&source),
                    source,
                },
            );
        }
    }
    Snippets {
        entries: snippets.into_values().collect(),
        skipped,
    }
}

pub fn valid_snippet_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn snippet_description(source: &str) -> Option<String> {
    let text = source.lines().next()?.trim().strip_prefix("--")?.trim();
    let text = text.strip_prefix("description:").unwrap_or(text).trim();
    if text.is_empty() {
        return None;
    }
    let mut short: String = text.chars().take(SNIPPET_DESCRIPTION_CHARS).collect();
    if text.chars().count() > SNIPPET_DESCRIPTION_CHARS {
        short.push('…');
    }
    Some(short)
}

fn snippet_input(source: &str) -> Option<Json> {
    for line in source.lines().take(8) {
        let Some(rest) = line.trim().strip_prefix("--") else {
            continue;
        };
        let Some(raw) = rest.trim().strip_prefix("input:") else {
            continue;
        };
        return serde_json::from_str(raw.trim()).ok();
    }
    None
}

fn tool_schema(name: &str) -> Option<Json> {
    native::tools()
        .into_iter()
        .find(|(tool, _)| *tool == name)
        .map(|(_, schema)| schema)
}

fn search_score(query: &str, name: &str, description: &str) -> u8 {
    if query.is_empty() {
        return 1;
    }
    if name.to_lowercase().contains(query) {
        2
    } else if description.to_lowercase().contains(query) {
        1
    } else {
        0
    }
}

fn search_value(query: &str, snippets: &Snippets, mcp: &[McpTool], verify: &[String]) -> Json {
    let query = query.trim().to_lowercase();
    let mut hits: Vec<(u8, String, Json)> = Vec::new();
    for &name in TOOLS
        .iter()
        .chain(WRITE_TOOLS)
        .chain(HOST_READS)
        .chain(HOST_WRITES)
    {
        let description = native::description(name);
        let score = search_score(&query, name, description);
        if score > 0 {
            hits.push((
                score,
                name.to_string(),
                serde_json::json!({
                    "kind": "tool",
                    "name": name,
                    "description": description
                }),
            ));
        }
    }
    if !verify.is_empty() {
        let description = format!("{}: {}", native::description("verify"), verify.join(", "));
        let score = search_score(&query, "verify", &description);
        if score > 0 {
            hits.push((
                score,
                "verify".to_string(),
                serde_json::json!({
                    "kind": "tool",
                    "name": "verify",
                    "description": description,
                    "capability": "destructive"
                }),
            ));
        }
    }
    for tool in mcp {
        let api = tool.api();
        let score = search_score(&query, &api, &tool.description);
        if score > 0 {
            hits.push((
                score,
                api.clone(),
                serde_json::json!({
                    "kind": "tool",
                    "name": api,
                    "description": tool.description,
                    "capability": tool.capability
                }),
            ));
        }
    }
    for snippet in &snippets.entries {
        let description = snippet.description.clone().unwrap_or_default();
        let score = search_score(&query, &snippet.name, &description);
        if score > 0 {
            hits.push((
                score,
                snippet.name.clone(),
                serde_json::json!({
                    "kind": "snippet",
                    "name": snippet.name,
                    "description": description
                }),
            ));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Json::Array(hits.into_iter().take(20).map(|(_, _, hit)| hit).collect())
}

fn describe_value(
    name: &str,
    snippets: &Snippets,
    mcp: &[McpTool],
    verify: &[String],
) -> Result<Json, String> {
    if TOOLS.contains(&name)
        || WRITE_TOOLS.contains(&name)
        || HOST_READS.contains(&name)
        || HOST_WRITES.contains(&name)
    {
        return Ok(serde_json::json!({
            "kind": "tool",
            "name": name,
            "description": native::description(name),
            "parameters": tool_schema(name).unwrap_or(Json::Null)
        }));
    }
    if name == "verify" && !verify.is_empty() {
        return Ok(serde_json::json!({
            "kind": "tool",
            "name": "verify",
            "description": native::description("verify"),
            "capability": "destructive",
            "parameters": native::verify_schema(verify)
        }));
    }
    if let Some(tool) = mcp.iter().find(|tool| tool.api() == name) {
        return Ok(serde_json::json!({
            "kind": "tool",
            "name": name,
            "description": tool.description,
            "capability": tool.capability,
            "parameters": tool.schema
        }));
    }
    if let Some(snippet) = snippets.entries.iter().find(|snippet| snippet.name == name) {
        return Ok(serde_json::json!({
            "kind": "snippet",
            "name": snippet.name,
            "description": snippet.description,
            "input": snippet.input
        }));
    }
    Err(format!("unknown tool or snippet '{name}'"))
}

/// Tool description with the snippet names the model can call.
pub fn description(root: &Path, verify: &[String]) -> String {
    let mut text = crate::native::description("code").to_string();
    if !verify.is_empty() {
        text.push_str("\nConfigured verification commands for tools.verify({name=...}): ");
        text.push_str(&verify.join(", "));
    }
    let snippets = load_snippets(root);
    if !snippets.entries.is_empty() {
        let listed: Vec<String> = snippets
            .entries
            .iter()
            .take(SNIPPETS_IN_DESCRIPTION)
            .map(|snippet| match &snippet.description {
                Some(description) => format!("{} ({description})", snippet.name),
                None => snippet.name.clone(),
            })
            .collect();
        text.push_str("\nSnippets callable with codemode.run(name, input): ");
        text.push_str(&listed.join(", "));
        if snippets.entries.len() > SNIPPETS_IN_DESCRIPTION {
            text.push_str(&format!(
                ", and {} more",
                snippets.entries.len() - SNIPPETS_IN_DESCRIPTION
            ));
        }
    }
    if !snippets.skipped.is_empty() {
        let skipped: Vec<&str> = snippets
            .skipped
            .iter()
            .take(5)
            .map(String::as_str)
            .collect();
        text.push_str("\nSkipped snippet files: ");
        text.push_str(&skipped.join(", "));
    }
    text
}

const MAX_SNIPPETS: usize = 64;
const MAX_SNIPPET_DEPTH: usize = 8;
const SNIPPET_DESCRIPTION_CHARS: usize = 60;
const SNIPPETS_IN_DESCRIPTION: usize = 32;
const STORE_FILE: &str = "ai_codemode.json";
const MAX_STORED_BYTES: usize = 1 << 20;

/// Path of the paused-execution file for this workspace. The workspace name is
/// sanitized by the config helper and the result must stay under the config
/// directory.
pub fn stored_path(root: &Path) -> Option<PathBuf> {
    let base = crate::config::config_dir()?;
    let path = crate::config::ai_workspace_dir_for(&base, root).join(STORE_FILE);
    path.starts_with(&base).then_some(path)
}

/// Persist a paused execution with owner-only permissions. Oversized runs are
/// dropped instead of written.
pub fn store(root: &Path, execution: &Execution) -> Result<(), String> {
    let path =
        stored_path(root).ok_or_else(|| "AI storage directory is unavailable".to_string())?;
    let bytes = serde_json::to_vec(execution).map_err(|error| error.to_string())?;
    if bytes.len() > MAX_STORED_BYTES {
        let _ = std::fs::remove_file(&path);
        return Err(format!(
            "paused script is larger than {MAX_STORED_BYTES} bytes"
        ));
    }
    let Some(parent) = path.parent() else {
        return Err("store path has no parent".to_string());
    };
    std::fs::create_dir_all(parent).map_err(|error| format!("store dir: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    write_private(&temporary, &bytes)?;
    std::fs::rename(&temporary, &path).map_err(|error| format!("store rename: {error}"))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("store file: {error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("store write: {error}"))?;
    file.sync_data()
        .map_err(|error| format!("store sync: {error}"))
}

/// Read a paused execution. Corrupt files and runs without a pending action are
/// removed and reported as absent.
pub fn load(root: &Path) -> Result<Option<Execution>, String> {
    let Some(path) = stored_path(root) else {
        return Ok(None);
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read store: {error}")),
    };
    match serde_json::from_slice::<Execution>(&bytes) {
        Ok(execution) if execution.paused.is_some() => Ok(Some(execution)),
        Ok(_) | Err(_) => {
            let _ = std::fs::remove_file(&path);
            Ok(None)
        }
    }
}

pub fn clear(root: &Path) {
    if let Some(path) = stored_path(root) {
        let _ = std::fs::remove_file(path);
    }
}

const HISTORY_FILE: &str = "ai_codemode_history.json";
const MAX_HISTORY: usize = 20;
const MAX_HISTORY_BYTES: usize = 1 << 20;

#[derive(Serialize, Deserialize)]
struct StoredHistory {
    version: u32,
    entries: Vec<CodeHistoryEntry>,
}

/// Path of the code-mode history file for this workspace.
pub fn history_path(root: &Path) -> Option<PathBuf> {
    let base = crate::config::config_dir()?;
    let path = crate::config::ai_workspace_dir_for(&base, root).join(HISTORY_FILE);
    path.starts_with(&base).then_some(path)
}

/// Persist the newest history rows, dropping the oldest until the file fits.
pub fn save_history(root: &Path, entries: &[CodeHistoryEntry]) -> Result<(), String> {
    let path =
        history_path(root).ok_or_else(|| "AI storage directory is unavailable".to_string())?;
    let mut kept: Vec<CodeHistoryEntry> = entries.iter().take(MAX_HISTORY).cloned().collect();
    loop {
        let stored = StoredHistory {
            version: 1,
            entries: kept.clone(),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|error| error.to_string())?;
        if bytes.len() <= MAX_HISTORY_BYTES {
            if kept.is_empty() {
                let _ = std::fs::remove_file(&path);
                return Ok(());
            }
            let Some(parent) = path.parent() else {
                return Err("history path has no parent".to_string());
            };
            std::fs::create_dir_all(parent).map_err(|error| format!("history dir: {error}"))?;
            let temporary = path.with_extension("json.tmp");
            write_private(&temporary, &bytes)?;
            return std::fs::rename(&temporary, &path)
                .map_err(|error| format!("history rename: {error}"));
        }
        if kept.pop().is_none() {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
    }
}

/// Read stored history. Corrupt or oversized rows are dropped; a corrupt file
/// is removed so it cannot fail every start.
pub fn load_history(root: &Path) -> Result<Vec<CodeHistoryEntry>, String> {
    let Some(path) = history_path(root) else {
        return Ok(Vec::new());
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("history read: {error}")),
    };
    match serde_json::from_slice::<StoredHistory>(&bytes) {
        Ok(stored) if stored.version == 1 => Ok(stored
            .entries
            .into_iter()
            .filter(|entry| entry.code.len() <= MAX_CODE_BYTES)
            .take(MAX_HISTORY)
            .collect()),
        Ok(_) => {
            let _ = std::fs::remove_file(&path);
            Err("history version is not supported".to_string())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            Err(format!("history is unreadable: {error}"))
        }
    }
}

pub fn clear_history(root: &Path) {
    if let Some(path) = history_path(root) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::json;

    use super::{Effects, Execution, Outcome, Pending, Permission, WriteRequest, run};

    type Policy = dyn Fn(&WriteRequest) -> Permission;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("seed a");
        fs::write(dir.path().join("b.txt"), "world\n").expect("seed b");
        dir
    }

    fn cleanup_workspace(dir: &tempfile::TempDir) {
        if let Some(storage) = crate::config::ai_workspace_dir(dir.path()) {
            std::fs::remove_dir_all(storage).ok();
        }
    }

    fn allow(_: &WriteRequest) -> Permission {
        Permission::Allow
    }

    fn ask(_: &WriteRequest) -> Permission {
        Permission::Ask
    }

    fn deny(_: &WriteRequest) -> Permission {
        Permission::Deny("not pre-approved".to_string())
    }

    fn run_pass(
        dir: &tempfile::TempDir,
        exec: &mut Execution,
        policy: &Policy,
        dirty: &[PathBuf],
        approved: bool,
    ) -> (Outcome, Effects) {
        run(exec, dir.path(), "git", dirty, 4000, policy, approved)
    }

    fn pass(dir: &tempfile::TempDir, exec: &mut Execution, policy: &Policy) -> (Outcome, Effects) {
        run_pass(dir, exec, policy, &[], false)
    }

    fn resume(
        dir: &tempfile::TempDir,
        exec: &mut Execution,
        policy: &Policy,
    ) -> (Outcome, Effects) {
        run_pass(dir, exec, policy, &[], true)
    }

    fn text(outcome: Outcome) -> Result<String, String> {
        match outcome {
            Outcome::Done(text) => Ok(text),
            Outcome::Paused(pending) => {
                Err(format!("paused at {} {}", pending.tool, pending.target))
            }
            Outcome::Failed(error) => Err(error),
        }
    }

    #[test]
    fn a_script_composes_tool_calls() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "local text = tools.read_file({path = 'a.txt'})\nreturn text:upper()",
        );
        let output = text(pass(&dir, &mut exec, &deny).0).expect("script runs");
        assert!(output.contains("HELLO"), "{output}");
        assert!(!output.contains("world"), "{output}");
    }

    #[test]
    fn the_tools_table_lists_read_and_write_tools() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "local names = {}\nfor name in pairs(tools) do names[#names + 1] = name end\ntable.sort(names)\nreturn table.concat(names, ',')",
        );
        let output = text(pass(&dir, &mut exec, &ask).0).expect("script runs");
        assert_eq!(
            output,
            "edit_file,git_commit,git_diff,git_log,git_stage,git_status,git_unstage,list_dir,lsp_apply_code_action,lsp_code_actions,lsp_declaration,lsp_definition,lsp_diagnostics,lsp_hover,lsp_implementation,lsp_references,lsp_symbols,lsp_type_definition,lsp_workspace_diagnostics,lsp_workspace_symbols,mcp_prompt,mcp_prompts,mcp_resource,mcp_resource_templates,mcp_resources,memory_read,memory_write,read_file,read_output,search,task,tasks,todo,write_file"
        );
    }

    #[test]
    fn io_os_and_package_are_absent() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "return tostring(io) .. ',' .. tostring(os) .. ',' .. tostring(require)",
        );
        let output = text(pass(&dir, &mut exec, &deny).0).expect("script runs");
        assert_eq!(output, "nil,nil,nil");
    }

    #[test]
    fn a_denied_write_raises_without_pausing() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "return tools.write_file({path = 'a.txt', snapshot = 'x', content = 'bye\\n'})",
        );
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("write is denied");
        assert!(error.contains("not pre-approved"), "{error}");
        assert!(exec.paused.is_none());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "hello\n"
        );
    }

    #[test]
    fn an_asked_write_pauses_then_resumes_with_replay() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "local out = tools.read_file({path = 'a.txt'})\n\
local wrote = tools.write_file({path = 'a.txt', snapshot = out:match('snapshot: (%x+)'), content = 'bye\\n'})\n\
return wrote .. '\\n' .. tools.read_file({path = 'a.txt'})",
        );
        let (outcome, effects) = pass(&dir, &mut exec, &ask);
        match outcome {
            Outcome::Paused(pending) => {
                assert_eq!(pending.tool, "write_file");
                assert_eq!(pending.target, "a.txt");
            }
            other => panic!("expected a pause, got {}", text(other).unwrap_or_default()),
        }
        assert!(effects.undo.is_empty());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "hello\n"
        );

        let (outcome, effects) = resume(&dir, &mut exec, &ask);
        let output = text(outcome).expect("script resumes");
        assert!(output.contains("wrote a.txt"), "{output}");
        assert!(output.contains("bye"), "{output}");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "bye\n"
        );
        assert_eq!(effects.undo.len(), 1);
        assert_eq!(effects.applied.len(), 1);
        assert_eq!(effects.applied[0].0, "a.txt");
        assert!(exec.paused.is_none());
    }

    #[test]
    fn approval_is_single_use_for_two_writes() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "tools.write_file({path = 'one.txt', content = '1'})\n\
return tools.write_file({path = 'two.txt', content = '2'})",
        );
        let (outcome, _) = pass(&dir, &mut exec, &ask);
        assert!(matches!(outcome, Outcome::Paused(_)));
        let (outcome, _) = resume(&dir, &mut exec, &ask);
        match outcome {
            Outcome::Paused(pending) => assert_eq!(pending.target, "two.txt"),
            other => panic!(
                "expected a second pause, got {}",
                text(other).unwrap_or_default()
            ),
        }
        assert!(dir.path().join("one.txt").exists());
        assert!(!dir.path().join("two.txt").exists());

        let (outcome, effects) = resume(&dir, &mut exec, &ask);
        text(outcome).expect("script completes");
        assert!(dir.path().join("two.txt").exists());
        assert_eq!(effects.undo.len(), 1);
        assert_eq!(effects.writes, vec!["write_file two.txt".to_string()]);
    }

    #[test]
    fn replay_mismatch_fails() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "tools.read_file({path = 'a.txt'})\n\
return tools.write_file({path = 'new.txt', content = 'x'})",
        );
        let (outcome, _) = pass(&dir, &mut exec, &ask);
        assert!(matches!(outcome, Outcome::Paused(_)));

        exec.code = "tools.read_file({path = 'b.txt'})\n\
return tools.write_file({path = 'new.txt', content = 'x'})"
            .to_string();
        let error = text(resume(&dir, &mut exec, &ask).0).expect_err("divergence fails");
        assert!(error.contains("replay divergence"), "{error}");
        assert!(!dir.path().join("new.txt").exists());
    }

    #[test]
    fn step_values_are_replayed() {
        let dir = workspace();
        fs::write(dir.path().join("counter.txt"), "old").expect("counter");
        let mut exec = Execution::new(
            "code",
            "local value = codemode.step('read', function()\n\
  return tools.read_file({path = 'counter.txt'})\n\
end)\n\
tools.write_file({path = 'new.txt', content = 'x'})\n\
return value",
        );
        let (outcome, _) = pass(&dir, &mut exec, &ask);
        assert!(matches!(outcome, Outcome::Paused(_)));
        assert_eq!(exec.values.len(), 1);

        fs::write(dir.path().join("counter.txt"), "new").expect("counter");
        let output = text(resume(&dir, &mut exec, &ask).0).expect("script completes");
        assert!(output.contains("old"), "step must be replayed: {output}");
        assert!(!output.contains("new"), "step ran twice: {output}");
    }

    #[test]
    fn writes_inside_a_step_are_rejected() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "return codemode.step('w', function()\n\
  return tools.write_file({path = 'x.txt', content = 'x'})\n\
end)",
        );
        let error = text(pass(&dir, &mut exec, &ask).0).expect_err("step write fails");
        assert!(
            error.contains("writes are not allowed inside codemode.step"),
            "{error}"
        );
        assert!(!dir.path().join("x.txt").exists());
    }

    #[test]
    fn print_output_precedes_the_result() {
        let dir = workspace();
        let mut exec = Execution::new("code", "print('a', 1)\nreturn { ok = true }");
        let output = text(pass(&dir, &mut exec, &deny).0).expect("script runs");
        assert!(output.starts_with("a\t1\n"), "{output}");
        assert!(output.contains("\"ok\": true"), "{output}");
    }

    #[test]
    fn a_dirty_buffer_is_rejected() {
        let dir = workspace();
        let dirty = vec![fs::canonicalize(dir.path().join("a.txt")).expect("canonical")];
        let mut exec = Execution::new("code", "return tools.read_file({path = 'a.txt'})");
        let error = text(run_pass(&dir, &mut exec, &deny, &dirty, false).0)
            .expect_err("dirty buffer is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
    }

    #[test]
    fn a_dirty_write_target_is_rejected_before_approval() {
        let dir = workspace();
        let dirty = vec![fs::canonicalize(dir.path().join("a.txt")).expect("canonical")];
        let mut exec = Execution::new(
            "code",
            "return tools.write_file({path = 'a.txt', snapshot = 'x', content = 'bye'})",
        );
        let error = text(run_pass(&dir, &mut exec, &allow, &dirty, false).0)
            .expect_err("dirty target is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
        assert!(exec.paused.is_none());
    }

    #[test]
    fn an_lsp_code_action_rejects_a_dirty_target_before_approval() {
        let dir = workspace();
        let dirty = vec![fs::canonicalize(dir.path().join("a.txt")).expect("canonical")];
        let mut exec = Execution::new(
            "code",
            "return tools.lsp_apply_code_action({path = 'a.txt', line = 1, column = 1, title = 'Fix'})",
        );
        let error = text(run_pass(&dir, &mut exec, &ask, &dirty, false).0)
            .expect_err("dirty target is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
        assert!(exec.paused.is_none());
    }

    fn add_snippet(dir: &tempfile::TempDir, name: &str, source: &str) {
        let path = dir.path().join(".i3-editor").join("codemode");
        fs::create_dir_all(&path).expect("snippet dir");
        fs::write(path.join(format!("{name}.lua")), source).expect("snippet");
    }

    #[test]
    fn a_snippet_runs_with_input() {
        let dir = workspace();
        add_snippet(
            &dir,
            "greet",
            "-- description: greet\nreturn function(input)\n  return 'hi ' .. input.name\nend\n",
        );
        let mut exec = Execution::new("code", "return codemode.run('greet', {name = 'bob'})");
        let output = text(pass(&dir, &mut exec, &deny).0).expect("snippet runs");
        assert_eq!(output, "hi bob");
    }

    #[test]
    fn a_snippet_write_pauses_and_replays() {
        let dir = workspace();
        add_snippet(
            &dir,
            "write",
            "return function(input)\n  return tools.write_file({path = input.path, content = 'x'})\nend\n",
        );
        let mut exec = Execution::new("code", "return codemode.run('write', {path = 'new.txt'})");
        let (outcome, _) = pass(&dir, &mut exec, &ask);
        assert!(matches!(outcome, Outcome::Paused(_)));
        let (outcome, effects) = resume(&dir, &mut exec, &ask);
        text(outcome).expect("script completes");
        assert_eq!(
            fs::read_to_string(dir.path().join("new.txt")).expect("file"),
            "x"
        );
        assert_eq!(effects.undo.len(), 1);
    }

    #[test]
    fn unknown_snippets_are_reported() {
        let dir = workspace();
        let mut exec = Execution::new("code", "return codemode.run('missing')");
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("unknown snippet");
        assert!(error.contains("unknown snippet 'missing'"), "{error}");
    }

    #[test]
    fn a_snippet_must_return_a_function() {
        let dir = workspace();
        add_snippet(&dir, "plain", "return 41\n");
        let mut exec = Execution::new("code", "return codemode.run('plain')");
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("not a function");
        assert!(error.contains("must return a function"), "{error}");
    }

    #[test]
    fn snippet_recursion_is_bounded() {
        let dir = workspace();
        add_snippet(
            &dir,
            "loop",
            "return function()\n  return codemode.run('loop')\nend\n",
        );
        let mut exec = Execution::new("code", "return codemode.run('loop')");
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("recursion stops");
        assert!(error.contains("recursion limit"), "{error}");
    }

    #[test]
    fn snippets_are_listed_in_the_description() {
        let dir = workspace();
        add_snippet(
            &dir,
            "greet",
            "-- greet the caller\nreturn function() return 1 end\n",
        );
        let description = super::description(dir.path(), &[]);
        assert!(
            description.contains("greet (greet the caller)"),
            "{description}"
        );
    }

    #[test]
    fn project_snippets_override_global_ones() {
        let global = tempfile::tempdir().expect("global");
        let project = tempfile::tempdir().expect("project");
        fs::write(
            global.path().join("dup.lua"),
            "return function() return 'global' end\n",
        )
        .expect("global snippet");
        fs::write(
            project.path().join("dup.lua"),
            "return function() return 'project' end\n",
        )
        .expect("project snippet");
        fs::write(
            project.path().join("bad name.lua"),
            "return function() end\n",
        )
        .expect("invalid name");
        let snippets =
            super::load_snippets_from(&[global.path().to_path_buf(), project.path().to_path_buf()]);
        assert_eq!(snippets.entries.len(), 1);
        assert_eq!(snippets.entries[0].name, "dup");
        assert!(snippets.entries[0].source.contains("project"));
        assert!(
            snippets
                .skipped
                .iter()
                .any(|entry| entry.contains("invalid name")),
            "{:?}",
            snippets.skipped
        );
    }

    #[test]
    fn search_and_describe_cover_tools_and_snippets() {
        let dir = workspace();
        add_snippet(
            &dir,
            "greet",
            "-- greet\n-- input: {\"name\":\"string\"}\nreturn function(input) return input.name end\n",
        );
        let mut exec = Execution::new(
            "code",
            "local names = {}\nfor _, hit in ipairs(codemode.search('read')) do names[#names + 1] = hit.name end\nlocal tool = codemode.describe('read_file')\nlocal snippet = codemode.describe('greet')\nreturn { names = names, parameters = tool.parameters ~= nil, input = snippet.input }",
        );
        let output = text(pass(&dir, &mut exec, &deny).0).expect("runs");
        assert!(output.contains("read_file"), "{output}");
        assert!(output.contains("read_output"), "{output}");
        assert!(output.contains("\"parameters\": true"), "{output}");
        assert!(output.contains("\"name\": \"string\""), "{output}");
    }

    #[test]
    fn search_matches_snippet_descriptions() {
        let dir = workspace();
        add_snippet(
            &dir,
            "greet",
            "-- greet the caller\nreturn function() end\n",
        );
        let mut exec = Execution::new(
            "code",
            "local hits = codemode.search('caller')\nreturn hits[1].name",
        );
        let output = text(pass(&dir, &mut exec, &deny).0).expect("runs");
        assert_eq!(output, "greet");
    }

    #[test]
    fn unknown_describes_are_errors() {
        let dir = workspace();
        let mut exec = Execution::new("code", "return codemode.describe('nope')");
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("unknown");
        assert!(error.contains("unknown tool or snippet 'nope'"), "{error}");
    }

    #[test]
    fn streaming_forwards_logs_and_keeps_them_out_of_the_result() {
        let dir = workspace();
        let mut exec = Execution::new("code", "print('one')\nprint('two')\nreturn 'done'");
        let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&lines);
        let log = move |line: &str| sink.borrow_mut().push(line.to_string());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &[],
            mcp_call: None,
            mcp_batch: None,
            verify: &[],
            log: Some(&log),
            audit: None,
            cancel,
        };
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        let output = text(outcome).expect("script runs");
        assert_eq!(output, "done");
        assert_eq!(&*lines.borrow(), &["one".to_string(), "two".to_string()]);
    }

    #[test]
    fn mcp_tools_are_callable_and_discoverable() {
        let dir = workspace();
        let catalog = vec![super::McpTool {
            server: "mock".to_string(),
            tool: "peek".to_string(),
            description: "Peek at a path".to_string(),
            schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            capability: "read-only".to_string(),
        }];
        let seen = std::cell::RefCell::new(Vec::new());
        let mcp_call = |server: &str, tool: &str, arguments: &serde_json::Value| {
            seen.borrow_mut().push(format!("{server}/{tool}"));
            Ok(format!(
                "{tool} {}",
                arguments["path"].as_str().unwrap_or("")
            ))
        };
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &catalog,
            verify: &[],
            mcp_call: Some(&mcp_call),
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local text = tools.mock__peek({path = 'a.txt'})\n\
local found = codemode.search('peek')\n\
local schema = codemode.describe('mock__peek')\n\
return text .. '|' .. found[1].name .. '|' .. schema.parameters.properties.path.type",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        let output = text(outcome).expect("script runs");
        assert_eq!(output, "peek a.txt|mock__peek|string");
        assert_eq!(&*seen.borrow(), &["mock/peek".to_string()]);
        cleanup_workspace(&dir);
    }

    #[test]
    fn configured_verify_command_is_discoverable_and_gated() {
        let dir = workspace();
        let names = vec!["test".to_string()];
        let host = |tool: &str, arguments: &serde_json::Value| {
            assert_eq!(tool, "verify");
            assert_eq!(arguments["name"], "test");
            Ok("verify test: passed in 0.0s\nverified".to_string())
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let make = || super::Frontend {
            policy: &policy,
            host: Some(&host),
            mcp: &[],
            verify: &names,
            mcp_call: None,
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut catalog = Execution::new(
            "code",
            "local tool = codemode.describe('verify')\n\
local hits = codemode.search('verify')\n\
return tool.parameters.properties.name.enum[1] .. '|' .. tool.capability .. '|' .. hits[1].name",
        );
        let (outcome, _) =
            super::run_with(&mut catalog, dir.path(), "git", &[], 4000, &make(), false);
        assert_eq!(text(outcome).expect("catalog"), "test|destructive|verify");

        let mut exec = Execution::new("code", "return tools.verify({name = 'test'})");
        let (outcome, _) = super::run_with(&mut exec, dir.path(), "git", &[], 4000, &make(), false);
        let pending = match outcome {
            Outcome::Paused(pending) => pending,
            other => panic!("{other:?}"),
        };
        assert_eq!(pending.tool, "verify");
        assert_eq!(pending.capability(), "destructive");
        assert!(pending.target.is_empty());

        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &make(), true);
        assert_eq!(
            text(outcome).expect("verify"),
            "verify test: passed in 0.0s\nverified"
        );
        assert_eq!(effects.writes, vec!["verify".to_string()]);
        cleanup_workspace(&dir);
    }

    #[test]
    fn subagent_tools_are_discoverable_and_gated() {
        let dir = workspace();
        let host = |tool: &str, arguments: &serde_json::Value| match tool {
            "task" => {
                assert_eq!(arguments["prompt"], "research");
                Ok("report".to_string())
            }
            "tasks" => {
                assert_eq!(
                    arguments["prompts"].as_array().map(Vec::len),
                    Some(2),
                    "{arguments}"
                );
                Ok("## Task 1\nreport 1".to_string())
            }
            other => panic!("unexpected host tool {other}"),
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let frontend = super::Frontend {
            policy: &policy,
            host: Some(&host),
            mcp: &[],
            verify: &[],
            mcp_call: None,
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut catalog = Execution::new(
            "code",
            "local t = codemode.describe('task')\n\
local b = codemode.describe('tasks')\n\
local hits = codemode.search('read-only subagents')\n\
return t.parameters.required[1] .. '|' .. tostring(b.parameters.properties.prompts.maxItems) .. '|' .. hits[1].name",
        );
        let (outcome, _) =
            super::run_with(&mut catalog, dir.path(), "git", &[], 4000, &frontend, false);
        assert_eq!(text(outcome).expect("catalog"), "prompt|4|tasks");

        let mut exec = Execution::new("code", "return tools.task({prompt = 'research'})");
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        let pending = match outcome {
            Outcome::Paused(pending) => pending,
            other => panic!("{other:?}"),
        };
        assert_eq!(pending.tool, "task");
        assert_eq!(pending.capability(), "destructive");
        assert!(pending.target.is_empty());

        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, true);
        assert_eq!(text(outcome).expect("task"), "report");
        assert_eq!(effects.writes, vec!["task".to_string()]);
        assert!(effects.undo.is_empty());

        let mut batch = Execution::new("code", "return tools.tasks({prompts = {'one', 'two'}})");
        let (outcome, _) =
            super::run_with(&mut batch, dir.path(), "git", &[], 4000, &frontend, false);
        let pending = match outcome {
            Outcome::Paused(pending) => pending,
            other => panic!("{other:?}"),
        };
        assert_eq!(pending.tool, "tasks");
        assert_eq!(pending.capability(), "destructive");
        assert!(pending.target.is_empty());

        let (outcome, effects) =
            super::run_with(&mut batch, dir.path(), "git", &[], 4000, &frontend, true);
        assert_eq!(text(outcome).expect("tasks"), "## Task 1\nreport 1");
        assert_eq!(effects.writes, vec!["tasks".to_string()]);
        assert!(effects.undo.is_empty());
        cleanup_workspace(&dir);
    }

    #[test]
    fn calls_and_time_are_counted_but_replays_are_not() {
        let dir = workspace();
        let catalog = vec![super::McpTool {
            server: "mock".to_string(),
            tool: "peek".to_string(),
            description: "Peek".to_string(),
            schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
            capability: "read-only".to_string(),
        }];
        let mcp_call = |_: &str, _: &str, arguments: &serde_json::Value| {
            Ok(arguments["text"].as_str().unwrap_or_default().to_string())
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &catalog,
            verify: &[],
            mcp_call: Some(&mcp_call),
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "tools.mock__peek({text = 'a'})\n\
return tools.write_file({path = 'out.txt', content = 'x'})",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        assert!(matches!(outcome, Outcome::Paused(_)), "{outcome:?}");
        assert_eq!(exec.calls(), 1);
        assert_eq!(exec.mcp_calls(), 1);

        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, true);
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
        assert_eq!(
            exec.calls(),
            2,
            "the replayed MCP read is not counted again"
        );
        assert_eq!(exec.mcp_calls(), 1);
        cleanup_workspace(&dir);
    }

    #[test]
    fn join_runs_read_only_mcp_calls_as_one_batch() {
        let dir = workspace();
        let catalog = vec![
            super::McpTool {
                server: "mock".to_string(),
                tool: "peek".to_string(),
                description: "Peek".to_string(),
                schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                capability: "read-only".to_string(),
            },
            super::McpTool {
                server: "mock".to_string(),
                tool: "echo".to_string(),
                description: "Echo".to_string(),
                schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
                capability: "write".to_string(),
            },
        ];
        let batches = std::cell::RefCell::new(0usize);
        let mcp_batch = |calls: &[(String, String, serde_json::Value)]| {
            *batches.borrow_mut() += 1;
            calls
                .iter()
                .map(|(_, _, arguments)| {
                    let path = arguments["path"].as_str().unwrap_or_default();
                    if path == "b" {
                        Err("boom".to_string())
                    } else {
                        Ok(path.to_string())
                    }
                })
                .collect::<Vec<_>>()
        };
        let audited = std::cell::RefCell::new(Vec::new());
        let audit = |record: &super::CallRecord| {
            audited
                .borrow_mut()
                .push(format!("{}:{}", record.tool, record.target));
        };
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &catalog,
            verify: &[],
            mcp_call: None,
            mcp_batch: Some(&mcp_batch),
            log: None,
            audit: Some(&audit),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local r = codemode.join({\n\
    {tool = 'mock__peek', arguments = {path = 'a'}},\n\
    {tool = 'mock__peek', arguments = {path = 'b'}},\n\
})\n\
return r[1].value .. '|' .. tostring(r[2].ok) .. '|' .. r[2].error",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        assert_eq!(text(outcome).expect("output"), "a|false|boom");
        assert_eq!(*batches.borrow(), 1);
        assert_eq!(exec.calls(), 2);
        assert_eq!(exec.mcp_calls(), 2);
        assert_eq!(
            &*audited.borrow(),
            &["mock__peek:a".to_string(), "mock__peek:b".to_string()]
        );

        let mut rejected = Execution::new("code", "return codemode.join({{tool = 'mock__echo'}})");
        let (outcome, _) = super::run_with(
            &mut rejected,
            dir.path(),
            "git",
            &[],
            4000,
            &frontend,
            false,
        );
        let error = text(outcome).expect_err("write tool rejected");
        assert!(error.contains("read-only tools"), "{error}");
        assert_eq!(*batches.borrow(), 1, "a rejected join runs no batch");
        cleanup_workspace(&dir);
    }

    #[test]
    fn join_runs_native_and_host_reads_with_mcp_calls() {
        let dir = workspace();
        let catalog = vec![super::McpTool {
            server: "mock".to_string(),
            tool: "peek".to_string(),
            description: "Peek".to_string(),
            schema: json!({"type": "object"}),
            capability: "read-only".to_string(),
        }];
        let mcp_seen = std::cell::RefCell::new(Vec::new());
        let mcp_batch = |calls: &[(String, String, serde_json::Value)]| {
            mcp_seen
                .borrow_mut()
                .extend(calls.iter().map(|(_, _, arguments)| arguments.clone()));
            calls
                .iter()
                .map(|(_, _, arguments)| {
                    Ok(arguments["text"].as_str().unwrap_or_default().to_string())
                })
                .collect::<Vec<_>>()
        };
        let host = |tool: &str, _: &serde_json::Value| Ok(format!("host:{tool}"));
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let audited = std::cell::RefCell::new(Vec::new());
        let audit = |record: &super::CallRecord| {
            audited
                .borrow_mut()
                .push(format!("{}:{}", record.tool, record.target));
        };
        let frontend = super::Frontend {
            policy: &policy,
            host: Some(&host),
            mcp: &catalog,
            verify: &[],
            mcp_call: None,
            mcp_batch: Some(&mcp_batch),
            log: None,
            audit: Some(&audit),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local r = codemode.join({\n\
    {tool = 'read_file', arguments = {path = 'a.txt'}},\n\
    {tool = 'todo'},\n\
    {tool = 'mock__peek', arguments = {text = 'mcp'}},\n\
})\n\
return tostring(r[1].ok) .. '|' .. tostring(r[1].value:find('hello', 1, true) ~= nil) .. '|' .. r[2].value .. '|' .. r[3].value",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        assert_eq!(text(outcome).expect("output"), "true|true|host:todo|mcp");
        assert_eq!(*mcp_seen.borrow(), vec![json!({"text": "mcp"})]);
        assert_eq!(exec.calls(), 3);
        assert_eq!(exec.mcp_calls(), 1);
        assert_eq!(
            &*audited.borrow(),
            &[
                "read_file:a.txt".to_string(),
                "todo:".to_string(),
                "mock__peek:".to_string()
            ]
        );

        let mut rejected = Execution::new(
            "code",
            "return codemode.join({\n\
    {tool = 'read_file', arguments = {path = 'a.txt'}},\n\
    {tool = 'write_file', arguments = {path = 'x.txt', content = 'x'}},\n\
})",
        );
        let (outcome, _) = super::run_with(
            &mut rejected,
            dir.path(),
            "git",
            &[],
            4000,
            &frontend,
            false,
        );
        let error = text(outcome).expect_err("write tool rejected");
        assert!(error.contains("read-only tools"), "{error}");
        assert_eq!(rejected.calls(), 0, "a rejected join charges nothing");
        assert_eq!(audited.borrow().len(), 3, "a rejected join runs nothing");
        cleanup_workspace(&dir);
    }

    #[test]
    fn join_replays_without_calling_the_batch_again() {
        let dir = workspace();
        let catalog = vec![super::McpTool {
            server: "mock".to_string(),
            tool: "peek".to_string(),
            description: "Peek".to_string(),
            schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            capability: "read-only".to_string(),
        }];
        let batches = std::cell::RefCell::new(0usize);
        let mcp_batch = |calls: &[(String, String, serde_json::Value)]| {
            *batches.borrow_mut() += 1;
            calls
                .iter()
                .map(|(_, _, arguments)| {
                    Ok(arguments["path"].as_str().unwrap_or_default().to_string())
                })
                .collect::<Vec<_>>()
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &catalog,
            verify: &[],
            mcp_call: None,
            mcp_batch: Some(&mcp_batch),
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local r = codemode.join({\n\
    {tool = 'mock__peek', arguments = {path = 'a'}},\n\
    {tool = 'mock__peek', arguments = {path = 'b'}},\n\
})\n\
local w = tools.write_file({path = 'out.txt', content = 'x'})\n\
return r[1].value .. '|' .. r[2].value",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        assert!(matches!(outcome, Outcome::Paused(_)), "{outcome:?}");
        assert_eq!(*batches.borrow(), 1);
        assert_eq!(exec.calls(), 2);

        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, true);
        assert_eq!(text(outcome).expect("output"), "a|b");
        assert_eq!(
            *batches.borrow(),
            1,
            "the replayed join does not call the batch again"
        );
        assert_eq!(exec.calls(), 3, "the read join replays, the write runs");
        assert_eq!(exec.mcp_calls(), 2);
        cleanup_workspace(&dir);
    }

    #[test]
    fn slow_tool_waits_do_not_consume_the_script_budget() {
        let dir = workspace();
        let host = |_: &str, _: &serde_json::Value| {
            std::thread::sleep(std::time::Duration::from_millis(5_300));
            Ok("slow".to_string())
        };
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let frontend = super::Frontend {
            policy: &policy,
            host: Some(&host),
            mcp: &[],
            verify: &[],
            mcp_call: None,
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local slow = tools.lsp_diagnostics({})\n\
local count = 0\n\
for index = 1, 200000 do count = count + index end\n\
return slow .. ':' .. tostring(count)",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        assert_eq!(
            text(outcome).expect("tool wait is not budget"),
            "slow:20000100000"
        );
        cleanup_workspace(&dir);
    }

    #[test]
    fn history_round_trips_and_drops_the_oldest_over_the_cap() {
        let dir = workspace();
        let entry = |at: u64, code: String| super::CodeHistoryEntry {
            status: "completed".to_string(),
            writes: 1,
            calls: 2,
            mcp_calls: 1,
            millis: 5,
            at,
            code,
            origin: super::Origin::Model,
        };
        let entries: Vec<_> = (0..18)
            .map(|index| entry(100 - index, "x".repeat(60 * 1024)))
            .collect();
        super::save_history(dir.path(), &entries).expect("save");
        let loaded = super::load_history(dir.path()).expect("load");
        assert!(loaded.len() < 18, "the oldest rows are dropped to fit");
        assert_eq!(loaded[0].at, 100);
        assert!(loaded.windows(2).all(|pair| pair[0].at > pair[1].at));
        super::clear_history(dir.path());
        assert!(super::load_history(dir.path()).expect("empty").is_empty());
        cleanup_workspace(&dir);
    }

    #[test]
    fn corrupt_history_is_discarded() {
        let dir = workspace();
        let path = super::history_path(dir.path()).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, "{not json").expect("write");
        assert!(super::load_history(dir.path()).is_err());
        assert!(!path.exists(), "a corrupt file cannot fail every start");
        cleanup_workspace(&dir);
    }

    #[test]
    fn pending_stores_from_before_servers_still_read() {
        let pending: Pending = serde_json::from_str(
            r#"{"tool":"write_file","target":"a.txt","arguments":{"path":"a.txt"},"call":"{}"}"#,
        )
        .expect("old pending loads");
        assert_eq!(pending.server, crate::native::SERVER);
        assert_eq!(pending.capability(), "destructive");
        assert_eq!(pending.api(), "write_file");
    }

    #[test]
    fn mcp_writes_pause_for_approval_and_replay() {
        let dir = workspace();
        let catalog = vec![super::McpTool {
            server: "mock".to_string(),
            tool: "echo".to_string(),
            description: "Echo text".to_string(),
            schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
            capability: "write".to_string(),
        }];
        let seen = std::cell::RefCell::new(Vec::new());
        let mcp_call = |server: &str, tool: &str, arguments: &serde_json::Value| {
            seen.borrow_mut().push(format!("{server}/{tool}"));
            Ok(arguments["text"].as_str().unwrap_or_default().to_string())
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &catalog,
            verify: &[],
            mcp_call: Some(&mcp_call),
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new("code", "return tools.mock__echo({text = 'hi'})");
        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        let pending = match outcome {
            Outcome::Paused(pending) => pending,
            other => panic!("expected a pause, got {other:?}"),
        };
        assert_eq!(pending.server, "mock");
        assert_eq!(pending.tool, "echo");
        assert_eq!(pending.capability(), "write");
        assert!(seen.borrow().is_empty(), "a pause does not call the server");
        assert!(effects.writes.is_empty());

        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, true);
        assert_eq!(text(outcome).expect("approved call runs"), "hi");
        assert_eq!(&*seen.borrow(), &["mock/echo".to_string()]);
        assert_eq!(effects.writes, vec!["mock/echo".to_string()]);
        assert!(effects.undo.is_empty(), "MCP writes carry no file undo");

        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, true);
        assert_eq!(text(outcome).expect("replay runs"), "hi");
        assert_eq!(
            &*seen.borrow(),
            &["mock/echo".to_string()],
            "a replay never repeats the MCP call"
        );
        assert!(
            effects.writes.is_empty(),
            "a replayed call is not a new write"
        );
        cleanup_workspace(&dir);
    }

    #[test]
    fn host_tools_run_on_the_host_and_gate_writes() {
        let dir = workspace();
        let seen = std::cell::RefCell::new(Vec::new());
        let host = |tool: &str, _: &serde_json::Value| {
            seen.borrow_mut().push(tool.to_string());
            Ok(format!("{tool} done"))
        };
        let policy = |_: &WriteRequest| Permission::Ask;
        let frontend = || super::Frontend {
            policy: &policy,
            host: Some(&host),
            mcp: &[],
            verify: &[],
            mcp_call: None,
            mcp_batch: None,
            log: None,
            audit: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut exec = Execution::new(
            "code",
            "local a = tools.lsp_diagnostics({})\nreturn tools.memory_write({text = 'x'})",
        );
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend(), false);
        let pending = match outcome {
            Outcome::Paused(pending) => pending,
            other => panic!("{other:?}"),
        };
        assert_eq!(pending.tool, "memory_write");
        assert_eq!(pending.target, crate::ai::rules::MEMORY_FILE);
        assert_eq!(&*seen.borrow(), &["lsp_diagnostics".to_string()]);

        let (outcome, effects) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend(), true);
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
        assert_eq!(
            &*seen.borrow(),
            &["lsp_diagnostics".to_string(), "memory_write".to_string()]
        );
        assert_eq!(effects.writes, vec!["memory_write MEMORY.md".to_string()]);
        assert!(effects.undo.is_empty());
        cleanup_workspace(&dir);
    }

    #[test]
    fn host_tools_without_a_host_are_rejected() {
        let dir = workspace();
        let mut exec = Execution::new("code", "return tools.todo({items = {}})");
        let error =
            text(run(&mut exec, dir.path(), "git", &[], 4000, &ask, false).0).expect_err("no host");
        assert!(error.contains("not available"), "{error}");
        cleanup_workspace(&dir);
    }

    #[test]
    fn cancellation_stops_a_running_pass() {
        let dir = workspace();
        let mut exec = Execution::new("code", "while true do end");
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let policy = |_: &WriteRequest| Permission::Deny("reads only".to_string());
        let log: Option<&dyn Fn(&str)> = None;
        let frontend = super::Frontend {
            policy: &policy,
            host: None,
            mcp: &[],
            verify: &[],
            mcp_call: None,
            mcp_batch: None,
            log,
            audit: None,
            cancel,
        };
        let (outcome, _) =
            super::run_with(&mut exec, dir.path(), "git", &[], 4000, &frontend, false);
        let error = text(outcome).expect_err("cancelled");
        assert!(error.contains("cancelled"), "{error}");
    }

    #[test]
    fn a_paused_execution_round_trips_through_the_store() {
        let dir = workspace();
        let mut exec = Execution::new(
            "code",
            "return tools.write_file({path = 'new.txt', content = 'x'})",
        );
        let (outcome, _) = pass(&dir, &mut exec, &ask);
        assert!(matches!(outcome, Outcome::Paused(_)));
        super::store(dir.path(), &exec).expect("store");
        let store = super::stored_path(dir.path()).expect("store path");
        assert!(store.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&store).expect("stat").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let loaded = super::load(dir.path()).expect("load").expect("stored");
        assert_eq!(loaded.id, "code");
        assert_eq!(loaded.code, exec.code);
        assert_eq!(loaded.steps.len(), exec.steps.len());
        assert!(loaded.paused.is_some());
        assert!(loaded.applied.is_empty());
        super::clear(dir.path());
        assert!(!store.exists());
        cleanup_workspace(&dir);
    }

    #[test]
    fn oversized_and_invalid_stores_are_discarded() {
        let dir = workspace();
        let store = super::stored_path(dir.path()).expect("store path");
        let mut exec = Execution::new("code", "x".repeat(super::MAX_STORED_BYTES + 1));
        exec.paused = Some(Pending {
            server: crate::native::SERVER.to_string(),
            tool: "write_file".to_string(),
            target: "a.txt".to_string(),
            arguments: json!({"path": "a.txt"}),
            capability: crate::native::capability("write_file").to_string(),
            call: "{}".to_string(),
        });
        assert!(super::store(dir.path(), &exec).is_err());
        assert!(!store.exists());

        fs::create_dir_all(store.parent().expect("parent")).expect("store dir");
        fs::write(&store, "not json").expect("corrupt");
        assert!(super::load(dir.path()).expect("load").is_none());
        assert!(!store.exists());

        let finished = Execution::new("code", "return 1");
        super::store(dir.path(), &finished).expect("store finished");
        assert!(super::load(dir.path()).expect("load").is_none());
        assert!(!store.exists());
        cleanup_workspace(&dir);
    }

    #[test]
    fn empty_code_is_rejected() {
        let dir = workspace();
        let mut exec = Execution::new("code", "  ");
        let error = text(pass(&dir, &mut exec, &deny).0).expect_err("empty code");
        assert!(error.contains("empty"), "{error}");
    }
}
