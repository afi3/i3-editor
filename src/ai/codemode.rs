//! Read-only Lua composition for the AI harness (`native/code`).
//!
//! The model gets one tool and writes a Lua script whose only capabilities are
//! the synchronous read-only native tools. There is no `io`, `os`, `package`,
//! or network access. An instruction hook bounds wall-clock time, and a tool
//! call cap plus a memory limit bound runaway scripts.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use serde_json::{Map, Value as Json};

use crate::native;

/// Tools a script may call. Every entry is synchronous and read-only.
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

const TIME_BUDGET: Duration = Duration::from_secs(5);
const MAX_TOOL_CALLS: usize = 128;
const MAX_CODE_BYTES: usize = 64 * 1024;
const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOG_LINES: usize = 200;
const INSTRUCTIONS_PER_HOOK: u32 = 10_000;
const MAX_TABLE_DEPTH: usize = 16;

pub fn run(root: &Path, git: &str, dirty: &[PathBuf], arguments: &Json) -> Result<String, String> {
    execute(root, git, dirty, arguments, TIME_BUDGET, MAX_TOOL_CALLS)
}

fn execute(
    root: &Path,
    git: &str,
    dirty: &[PathBuf],
    arguments: &Json,
    budget: Duration,
    max_calls: usize,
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

    let root = root.to_path_buf();
    let git = git.to_string();
    let dirty: Rc<Vec<PathBuf>> = Rc::new(dirty.to_vec());
    let calls = Rc::new(Cell::new(0usize));
    let tools = lua.create_table().map_err(lua_error)?;
    for &name in TOOLS {
        let tool_root = root.clone();
        let tool_git = git.clone();
        let tool_dirty = Rc::clone(&dirty);
        let tool_calls = Rc::clone(&calls);
        let call = lua
            .create_function(move |_, arguments: Value| {
                if tool_calls.get() >= max_calls {
                    return Err(mlua::Error::runtime(format!(
                        "{name}: tool call limit reached ({max_calls})"
                    )));
                }
                tool_calls.set(tool_calls.get() + 1);
                let arguments = tool_arguments(name, arguments).map_err(mlua::Error::runtime)?;
                call_tool(name, &tool_root, &tool_git, &tool_dirty, &arguments)
                    .map_err(mlua::Error::runtime)
            })
            .map_err(lua_error)?;
        tools.set(name, call).map_err(lua_error)?;
    }
    globals.set("tools", tools).map_err(lua_error)?;

    let deadline = Instant::now() + budget;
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

    let result: mlua::Result<Value> = lua.load(code).set_name("codemode").eval();
    lua.remove_global_hook();
    let value = result.map_err(lua_error)?;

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

/// Match `native/read_file`, which refuses to read a buffer with unsaved edits.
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

    use super::execute;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("seed a");
        fs::write(dir.path().join("b.txt"), "world\n").expect("seed b");
        dir
    }

    fn run(dir: &tempfile::TempDir, code: &str) -> Result<String, String> {
        execute(
            dir.path(),
            "git",
            &[],
            &json!({"code": code}),
            Duration::from_secs(2),
            8,
        )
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
    fn only_read_only_tools_are_exposed() {
        let dir = workspace();
        let output = run(
            &dir,
            "local names = {}\nfor name in pairs(tools) do names[#names + 1] = name end\ntable.sort(names)\nreturn table.concat(names, ',')",
        )
        .expect("script runs");
        assert_eq!(
            output,
            "git_diff,git_log,git_status,list_dir,memory_read,read_file,read_output,search"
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
    fn write_tools_are_unreachable() {
        let dir = workspace();
        let error = run(
            &dir,
            "return tools.write_file({path = 'a.txt', content = 'x'})",
        )
        .expect_err("write tool is nil");
        assert!(error.contains("write_file"), "{error}");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).expect("file"),
            "hello\n"
        );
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
        let error = execute(
            dir.path(),
            "git",
            &[],
            &json!({"code": "while true do end"}),
            Duration::from_millis(50),
            8,
        )
        .expect_err("budget stops the loop");
        assert!(error.contains("budget"), "{error}");
    }

    #[test]
    fn the_tool_call_cap_stops_fan_out() {
        let dir = workspace();
        let error = execute(
            dir.path(),
            "git",
            &[],
            &json!({"code": "for _ = 1, 5 do tools.read_file({path = 'a.txt'}) end\nreturn 'done'"}),
            Duration::from_secs(2),
            2,
        )
        .expect_err("call cap stops the loop");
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
        let error = execute(
            dir.path(),
            "git",
            &dirty,
            &json!({"code": "return tools.read_file({path = 'a.txt'})"}),
            Duration::from_secs(2),
            8,
        )
        .expect_err("dirty buffer is rejected");
        assert!(error.contains("unsaved changes"), "{error}");
    }

    #[test]
    fn empty_code_is_rejected() {
        let dir = workspace();
        let error = run(&dir, "  ").expect_err("empty code");
        assert!(error.contains("empty"), "{error}");
    }
}
