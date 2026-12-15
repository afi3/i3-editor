//! Read-only and pre-approved writes for the AI harness (`native/code`).
//!
//! The model gets one tool and writes a Lua script whose capabilities are the
//! synchronous native tools: all read-only tools plus `write_file` and
//! `edit_file`. There is no `io`, `os`, `package`, shell, or network access. An
//! instruction hook bounds wall-clock time, and a tool call cap plus a memory
//! limit bound runaway scripts.
//!
//! Writes never approve themselves. The host passes a policy callback that
//! reuses the normal per-target approval decision (mode, session and persisted
//! grants, restricted folders), so a script can only write where the user has
//! already approved that exact tool and target.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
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

const TIME_BUDGET: Duration = Duration::from_secs(5);
const MAX_TOOL_CALLS: usize = 128;
const MAX_WRITES: usize = 16;
const MAX_CODE_BYTES: usize = 64 * 1024;
const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOG_LINES: usize = 200;
const INSTRUCTIONS_PER_HOOK: u32 = 10_000;
const MAX_TABLE_DEPTH: usize = 16;

/// Side effects a script produced, applied by the host after it returns.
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
}

struct Limits {
    preview_chars: usize,
    budget: Duration,
    max_calls: usize,
}

/// Run one script. Effects are returned even when the script fails, because a
/// write may already have been applied before a later error.
pub fn run(
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    preview_chars: usize,
    write_policy: &dyn Fn(&str, &str) -> Result<(), String>,
    arguments: &Json,
) -> (Result<String, String>, Effects) {
    execute(
        root,
        git,
        dirty,
        write_policy,
        arguments,
        Limits {
            preview_chars,
            budget: TIME_BUDGET,
            max_calls: MAX_TOOL_CALLS,
        },
    )
}

fn execute(
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    write_policy: &dyn Fn(&str, &str) -> Result<(), String>,
    arguments: &Json,
    limits: Limits,
) -> (Result<String, String>, Effects) {
    let effects = Rc::new(RefCell::new(Effects::default()));
    let result = execute_inner(root, git, dirty, write_policy, arguments, limits, &effects);
    let effects = match Rc::try_unwrap(effects) {
        Ok(cell) => cell.into_inner(),
        Err(shared) => std::mem::take(&mut *shared.borrow_mut()),
    };
    (result, effects)
}

fn execute_inner(
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    write_policy: &dyn Fn(&str, &str) -> Result<(), String>,
    arguments: &Json,
    limits: Limits,
    effects: &Rc<RefCell<Effects>>,
) -> Result<String, String> {
    let code = arguments
        .get("code")
        .and_then(Json::as_str)
        .ok_or_else(|| "code must be a string".to_string())?;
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

    let deadline = Instant::now() + limits.budget;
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

    let dirty: Rc<Vec<PathBuf>> = Rc::new(dirty.to_vec());
    let calls = Rc::new(Cell::new(0usize));
    let value = lua.scope(|scope| {
        let tools = lua.create_table()?;
        for &name in TOOLS {
            let tool_root = root;
            let tool_git = git;
            let tool_dirty = Rc::clone(&dirty);
            let tool_calls = Rc::clone(&calls);
            let call = scope.create_function(move |_, arguments: Value| {
                charge(&tool_calls, limits.max_calls)?;
                let arguments = tool_arguments(name, arguments).map_err(mlua::Error::runtime)?;
                call_tool(name, tool_root, tool_git, &tool_dirty, &arguments)
                    .map_err(mlua::Error::runtime)
            })?;
            tools.set(name, call)?;
        }
        for &name in WRITE_TOOLS {
            let tool_root = root;
            let tool_dirty = Rc::clone(&dirty);
            let tool_calls = Rc::clone(&calls);
            let tool_effects = Rc::clone(effects);
            let call = scope.create_function(move |_, arguments: Value| {
                charge(&tool_calls, limits.max_calls)?;
                let arguments = tool_arguments(name, arguments).map_err(mlua::Error::runtime)?;
                call_write_tool(
                    name,
                    tool_root,
                    &tool_dirty,
                    limits.preview_chars,
                    write_policy,
                    &tool_effects,
                    &arguments,
                )
                .map_err(mlua::Error::runtime)
            })?;
            tools.set(name, call)?;
        }
        globals.set("tools", tools)?;
        lua.load(code).set_name("codemode").eval::<Value>()
    });

    let result = value.map_err(lua_error);
    lua.remove_global_hook();
    let value = result?;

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

fn charge(calls: &Cell<usize>, max_calls: usize) -> mlua::Result<()> {
    if calls.get() >= max_calls {
        return Err(mlua::Error::runtime(format!(
            "tool call limit reached ({max_calls})"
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

fn call_write_tool(
    name: &str,
    root: &Path,
    dirty: &[PathBuf],
    preview_chars: usize,
    write_policy: &dyn Fn(&str, &str) -> Result<(), String>,
    effects: &RefCell<Effects>,
    arguments: &Json,
) -> Result<String, String> {
    let target = arguments
        .get("path")
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{name}: path must be a string"))?;
    if effects.borrow().writes.len() >= MAX_WRITES {
        return Err(format!("write limit reached ({MAX_WRITES})"));
    }
    reject_dirty(root, arguments, dirty)?;
    write_policy(name, target)?;
    let preview = match name {
        "write_file" => native::preview_write(root, arguments)?,
        _ => native::preview_edit(root, arguments)?,
    };
    let (text, undo) = match name {
        "write_file" => native::write_with_undo(root, arguments)?,
        _ => native::edit_with_undo(root, arguments)?,
    };
    let path = native::resolve_path(root, target).ok();
    let mut effects = effects.borrow_mut();
    effects
        .previews
        .push(super::truncate_text(&preview, preview_chars));
    effects.writes.push(format!("{name} {target}"));
    effects.undo.push(undo);
    if let Some(path) = path {
        effects.reload.push(path);
    }
    Ok(text)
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use serde_json::json;

    use super::{Effects, Limits, execute};

    type Policy = dyn Fn(&str, &str) -> Result<(), String>;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("seed a");
        fs::write(dir.path().join("b.txt"), "world\n").expect("seed b");
        dir
    }

    fn allow(_: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn deny(tool: &str, target: &str) -> Result<(), String> {
        Err(format!("{tool} {target} is not pre-approved"))
    }

    fn run_with(
        dir: &tempfile::TempDir,
        code: &str,
        policy: &Policy,
    ) -> (Result<String, String>, Effects) {
        execute(
            dir.path(),
            "git",
            &[],
            policy,
            &json!({"code": code}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_secs(2),
                max_calls: 8,
            },
        )
    }

    fn run(dir: &tempfile::TempDir, code: &str) -> Result<String, String> {
        run_with(dir, code, &deny).0
    }

    #[test]
    fn a_script_composes_tool_calls() {
        let dir = workspace();
        let output = run(
            &dir,
            "local text = tools.read_file({path = 'a.txt'})\nreturn text:upper()",
        )
        .expect("script runs");
        assert!(output.contains("HELLO"), "{output}");
        assert!(!output.contains("world"), "{output}");
    }

    #[test]
    fn the_tools_table_lists_read_and_write_tools() {
        let dir = workspace();
        let output = run(
            &dir,
            "local names = {}\nfor name in pairs(tools) do names[#names + 1] = name end\ntable.sort(names)\nreturn table.concat(names, ',')",
        )
        .expect("script runs");
        assert_eq!(
            output,
            "edit_file,git_diff,git_log,git_status,list_dir,memory_read,read_file,read_output,search,write_file"
        );
    }

    #[test]
    fn io_os_and_package_are_absent() {
        let dir = workspace();
        let output = run(
            &dir,
            "return tostring(io) .. ',' .. tostring(os) .. ',' .. tostring(require)",
        )
        .expect("script runs");
        assert_eq!(output, "nil,nil,nil");
    }

    #[test]
    fn write_file_is_rejected_without_approval() {
        let dir = workspace();
        let (result, effects) = run_with(
            &dir,
            "return tools.write_file({path = 'a.txt', snapshot = 'x', content = 'bye\\n'})",
            &deny,
        );
        let error = result.expect_err("write is denied");
        assert!(error.contains("not pre-approved"), "{error}");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "hello\n"
        );
        assert!(effects.undo.is_empty());
    }

    #[test]
    fn approved_write_applies_and_records_effects() {
        let dir = workspace();
        let code = "local snapshot = tools.read_file({path = 'a.txt'}):match('snapshot: (%x+)')\n\
local wrote = tools.write_file({path = 'a.txt', snapshot = snapshot, content = 'bye\\n'})\n\
return wrote .. '\\n' .. tools.read_file({path = 'a.txt'})";
        let (result, effects) = run_with(&dir, code, &allow);
        let output = result.expect("write runs");
        assert!(output.contains("wrote a.txt"), "{output}");
        assert!(output.contains("bye"), "{output}");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "bye\n"
        );
        assert_eq!(effects.writes, vec!["write_file a.txt".to_string()]);
        assert_eq!(effects.undo.len(), 1);
        assert_eq!(effects.reload.len(), 1);
        assert!(
            effects.previews[0].contains("+ bye"),
            "{:?}",
            effects.previews
        );
    }

    #[test]
    fn approved_edit_applies_with_undo() {
        let dir = workspace();
        let code = "local out = tools.read_file({path = 'a.txt'})\n\
local snapshot = out:match('snapshot: (%x+)')\n\
local hash = out:match('%d+:(%x+)|')\n\
return tools.edit_file({path = 'a.txt', snapshot = snapshot, edits = {{line = 1, hash = hash, text = 'jello'}}})";
        let (result, effects) = run_with(&dir, code, &allow);
        result.expect("edit runs");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "jello\n"
        );
        assert_eq!(effects.writes, vec!["edit_file a.txt".to_string()]);
        assert_eq!(effects.undo.len(), 1);
    }

    #[test]
    fn a_dirty_write_target_is_rejected() {
        let dir = workspace();
        let dirty = vec![fs::canonicalize(dir.path().join("a.txt")).expect("canonical")];
        let (result, effects) = execute(
            dir.path(),
            "git",
            &dirty,
            &allow,
            &json!({"code": "return tools.write_file({path = 'a.txt', snapshot = 'x', content = 'bye'})"}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_secs(2),
                max_calls: 8,
            },
        );
        let error = result.expect_err("dirty target is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
        assert!(effects.undo.is_empty());
    }

    #[test]
    fn print_output_precedes_the_result() {
        let dir = workspace();
        let output = run(&dir, "print('a', 1)\nreturn { ok = true }").expect("script runs");
        assert!(output.starts_with("a\t1\n"), "{output}");
        assert!(output.contains("\"ok\": true"), "{output}");
    }

    #[test]
    fn a_runaway_script_hits_the_time_budget() {
        let dir = workspace();
        let (result, _) = execute(
            dir.path(),
            "git",
            &[],
            &deny,
            &json!({"code": "while true do end"}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_millis(50),
                max_calls: 8,
            },
        );
        let error = result.expect_err("budget stops the loop");
        assert!(error.contains("budget"), "{error}");
    }

    #[test]
    fn the_write_limit_stops_a_batch() {
        let dir = workspace();
        let (result, _) = execute(
            dir.path(),
            "git",
            &[],
            &allow,
            &json!({"code": "for i = 1, 17 do tools.write_file({path = 'w' .. i .. '.txt', content = 'x'}) end\nreturn 'done'"}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_secs(2),
                max_calls: 32,
            },
        );
        let error = result.expect_err("write limit stops the batch");
        assert!(error.contains("write limit"), "{error}");
    }

    #[test]
    fn the_tool_call_cap_stops_fan_out() {
        let dir = workspace();
        let (result, _) = execute(
            dir.path(),
            "git",
            &[],
            &deny,
            &json!({"code": "for _ = 1, 5 do tools.read_file({path = 'a.txt'}) end\nreturn 'done'"}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_secs(2),
                max_calls: 2,
            },
        );
        let error = result.expect_err("call cap stops the loop");
        assert!(error.contains("tool call limit"), "{error}");
    }

    #[test]
    fn tool_arguments_must_be_a_table() {
        let dir = workspace();
        let error = run(&dir, "return tools.read_file('a.txt')").expect_err("string argument");
        assert!(error.contains("arguments must be a table"), "{error}");
    }

    #[test]
    fn a_dirty_buffer_is_rejected() {
        let dir = workspace();
        let dirty = vec![fs::canonicalize(dir.path().join("a.txt")).expect("canonical")];
        let (result, _) = execute(
            dir.path(),
            "git",
            &dirty,
            &deny,
            &json!({"code": "return tools.read_file({path = 'a.txt'})"}),
            Limits {
                preview_chars: 4000,
                budget: Duration::from_secs(2),
                max_calls: 8,
            },
        );
        let error = result.expect_err("dirty buffer is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
    }

    #[test]
    fn empty_code_is_rejected() {
        let dir = workspace();
        let error = run(&dir, "  ").expect_err("empty code");
        assert!(error.contains("empty"), "{error}");
    }
}
