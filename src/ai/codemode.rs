//! Resumable Lua composition for the AI harness (`native/code`).
//!
//! The model gets one tool and writes a Lua script whose capabilities are the
//! synchronous native tools: the read-only tools plus `write_file` and
//! `edit_file`. There is no `io`, `os`, `package`, shell, or network access. An
//! instruction hook bounds wall-clock time, and a tool call cap plus a memory
//! limit bound runaway scripts.
//!
//! An execution is resumable. A write that the host policy does not allow yet
//! stops the pass and records a [`Pending`] action; approving it re-runs the
//! same script, replaying every recorded tool result and `codemode.step` value
//! instead of repeating side effects. A replayed call must have the same tool,
//! target, and arguments, otherwise the execution fails with a divergence.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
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
    pub tool: String,
    pub target: String,
    pub arguments: Json,
    call: String,
}

impl Pending {
    pub fn capability(&self) -> &'static str {
        native::capability(&self.tool)
    }
}

/// Durable state for one `native/code` tool call across passes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Execution {
    pub id: String,
    pub code: String,
    pub paused: Option<Pending>,
    steps: Vec<Step>,
    values: Vec<StepValue>,
    writes: usize,
    /// Applied writes so the host can offer a rollback.
    #[serde(skip)]
    pub applied: Vec<(String, String)>,
}

impl Execution {
    pub fn new(id: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            code: code.into(),
            paused: None,
            steps: Vec::new(),
            values: Vec::new(),
            writes: 0,
            applied: Vec::new(),
        }
    }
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
    /// Tool calls inside `codemode.step` run once with the step and are not
    /// logged separately; a replayed step skips them.
    in_step: bool,
}

struct Pass<'a> {
    root: &'a Path,
    git: &'a str,
    dirty: &'a [PathBuf],
    preview_chars: usize,
    policy: &'a dyn Fn(&str, &str) -> Permission,
    log: &'a Rc<RefCell<PassLog>>,
    effects: &'a Rc<RefCell<Effects>>,
}

/// Run one pass over `exec`. `approve_pending` marks the action from the last
/// pause as approved by the user for this call only.
pub fn run(
    exec: &mut Execution,
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    preview_chars: usize,
    policy: &dyn Fn(&str, &str) -> Permission,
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
        in_step: false,
    }));
    let pass = Pass {
        root,
        git,
        dirty,
        preview_chars,
        policy,
        log: &log,
        effects: &effects,
    };
    let result = execute_pass(&exec.code, &pass);

    let log = match Rc::try_unwrap(log) {
        Ok(log) => log.into_inner(),
        Err(shared) => std::mem::take(&mut *shared.borrow_mut()),
    };
    exec.steps.extend(log.fresh_steps);
    exec.values.extend(log.fresh_values);
    exec.writes = log.writes;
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
    let sink = Rc::clone(&logs);
    let print = lua
        .create_function(move |lua, args: mlua::Variadic<Value>| {
            let mut parts = Vec::new();
            for value in args {
                let text = match lua.coerce_string(value)? {
                    Some(text) => text.to_string_lossy(),
                    None => "<table>".to_string(),
                };
                parts.push(text);
            }
            let mut lines = sink.borrow_mut();
            if lines.len() < MAX_LOG_LINES {
                lines.push(parts.join("\t"));
            }
            Ok(())
        })
        .map_err(lua_error)?;
    globals.set("print", print).map_err(lua_error)?;

    let deadline = Instant::now() + TIME_BUDGET;
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(INSTRUCTIONS_PER_HOOK),
        move |_, _| {
            if Instant::now() >= deadline {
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
        let tools = lua.create_table()?;
        for &name in TOOLS {
            let tool_root = pass.root;
            let tool_git = pass.git;
            let tool_dirty = Rc::clone(&dirty);
            let tool_calls = Rc::clone(&calls);
            let tool_log = Rc::clone(pass.log);
            let call = scope.create_function(move |_, arguments: Value| {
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
                let result = call_tool(name, tool_root, tool_git, &tool_dirty, &arguments);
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
            tools.set(name, call)?;
        }
        for &name in WRITE_TOOLS {
            let tool_root = pass.root;
            let tool_dirty = Rc::clone(&dirty);
            let tool_calls = Rc::clone(&calls);
            let tool_log = Rc::clone(pass.log);
            let tool_effects = Rc::clone(pass.effects);
            let tool_policy = pass.policy;
            let preview_chars = pass.preview_chars;
            let call = scope.create_function(move |_, arguments: Value| {
                charge(&tool_calls)?;
                if tool_log.borrow().paused {
                    return Err(mlua::Error::runtime(PAUSE));
                }
                let arguments = tool_arguments(name, arguments).map_err(mlua::Error::runtime)?;
                if tool_log.borrow().in_step {
                    return Err(mlua::Error::runtime(
                        "writes are not allowed inside codemode.step",
                    ));
                }
                let target = path_argument(&arguments);
                let call = canonical(&arguments);
                if let Some(result) = {
                    let mut log = tool_log.borrow_mut();
                    replay(&mut log, name, &target, &call)
                } {
                    return result.map_err(mlua::Error::runtime);
                }
                reject_dirty(tool_root, &arguments, &tool_dirty).map_err(mlua::Error::runtime)?;
                let approved = {
                    let mut log = tool_log.borrow_mut();
                    if log.writes >= MAX_WRITES {
                        return Err(mlua::Error::runtime(format!(
                            "write limit reached ({MAX_WRITES})"
                        )));
                    }
                    if log
                        .expected
                        .as_ref()
                        .is_some_and(|pending| pending.matches(name, &target, &call))
                    {
                        log.expected = None;
                        true
                    } else {
                        false
                    }
                };
                match if approved {
                    Permission::Allow
                } else {
                    tool_policy(name, &target)
                } {
                    Permission::Allow => {}
                    Permission::Ask => {
                        let mut log = tool_log.borrow_mut();
                        log.pending = Some(Pending {
                            tool: name.to_string(),
                            target,
                            arguments,
                            call,
                        });
                        log.paused = true;
                        return Err(mlua::Error::runtime(PAUSE));
                    }
                    Permission::Deny(reason) => {
                        let mut log = tool_log.borrow_mut();
                        log.fresh_steps.push(Step {
                            tool: name.to_string(),
                            target,
                            call,
                            result: Recorded::Err(reason.clone()),
                        });
                        return Err(mlua::Error::runtime(reason));
                    }
                }
                match apply_write(name, tool_root, &tool_dirty, &arguments) {
                    Ok(write) => {
                        let mut log = tool_log.borrow_mut();
                        log.writes += 1;
                        log.fresh_steps.push(Step {
                            tool: name.to_string(),
                            target: target.clone(),
                            call,
                            result: Recorded::Ok(write.text.clone()),
                        });
                        drop(log);
                        let mut effects = tool_effects.borrow_mut();
                        effects
                            .previews
                            .push(super::truncate_text(&write.preview, preview_chars));
                        effects.writes.push(format!("{name} {target}"));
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
                        let mut log = tool_log.borrow_mut();
                        log.fresh_steps.push(Step {
                            tool: name.to_string(),
                            target,
                            call,
                            result: Recorded::Err(error.clone()),
                        });
                        Err(mlua::Error::runtime(error))
                    }
                }
            })?;
            tools.set(name, call)?;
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

    let mut text = logs.borrow().join("\n");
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
        self.tool == tool && self.target == target && self.call == call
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::json;

    use super::{Effects, Execution, Outcome, Pending, Permission, run};

    type Policy = dyn Fn(&str, &str) -> Permission;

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

    fn allow(_: &str, _: &str) -> Permission {
        Permission::Allow
    }

    fn ask(_: &str, _: &str) -> Permission {
        Permission::Ask
    }

    fn deny(_: &str, _: &str) -> Permission {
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
            "edit_file,git_diff,git_log,git_status,list_dir,memory_read,read_file,read_output,search,write_file"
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
            tool: "write_file".to_string(),
            target: "a.txt".to_string(),
            arguments: json!({"path": "a.txt"}),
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
