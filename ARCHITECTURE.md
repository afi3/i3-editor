# Architecture

Normative requirements live in `MASTER.md`. This file records the decisions
taken while implementing them, including the two places where the code
deliberately deviates.

## Modules

| Path | Responsibility |
|---|---|
| `src/main.rs` | CLI parsing, terminal lifecycle, error reporting |
| `src/app/` | Event loop, key routing, prompts, command dispatch |
| `src/state.rs` | `AppState`, ids, pane viewport state |
| `src/command.rs` | The complete mutation vocabulary |
| `src/editor/` | Document, undo history, grapheme/cell helpers |
| `src/workspace/` | Layout tree, workspace manager |
| `src/explorer/` | Lazy tree, `.gitignore` filtering, filesystem ops |
| `src/input/` | Key combinations, binding presets, prompt state |
| `src/ui/` | Read-only rendering, rect computation |
| `src/config/` | TOML loading with per-section fallback |
| `src/terminal.rs` | Raw mode, bracketed paste, mouse, cleanup |
| `src/clipboard.rs` | Internal clipboard plus OSC 52 |

`main.rs` wires them; no module owns more than one concern.

## Decisions

**Document, pane, and workspace stay separate.** A document owns the rope and
history; a pane owns cursor, selection, and scroll; a workspace owns a layout
tree. Two panes can show one buffer, which is why cursor state is never stored
on `Document`.

**Split axes are `LeftRight` and `TopBottom`.** Ratatui's
`Direction::Horizontal` means left-to-right, while "horizontal split" is
commonly read as top-to-bottom. Renaming the axes removes the translation.

**Indentation is per document.** `Document.indent` resolves the workspace-root
`.editorconfig` over language defaults (Go/Makefile tabs) over the global
`[editor]` settings. Tab insertion, tab rendering, cursor movement, and mouse
hit-testing all read that width instead of the global value; `/`-relative
`.editorconfig` sections are matched with `globset`. `Document::open` and
`reload` share a bounded reader that refuses files above 16 MiB before they are
copied into a rope.

**Splits store weights, one per child.** A `u16` per child in `1..=100`,
normalized for rendering. A single ratio cannot describe three children.

**Rectangles are computed in this crate, not by `Layout` constraints.**
`Layout` cannot guarantee the minimum pane size while distributing leftover
cells, so `workspace::layout::split_area` performs the split and Ratatui renders
into the result. This is the one deliberate deviation from "use Ratatui Layout
for split calculation", traded for the mandatory minimum-size rule.

**Minimums are enforced, not hoped for.** `MIN_PANE_ROWS = 4`,
`MIN_PANE_COLS = 10`, viewport arithmetic is saturating everywhere, and a split
is rejected when the computed rects would be smaller.

**Layout changes refresh the rect cache immediately.** `refresh_layout_rects`
runs after split, close, and workspace switches, so focus movement and mouse
hit-testing never read a stale map.

**Fullscreen is a view filter, not a layout mutation.** `AppState::fullscreen`
holds one pane id; `ui::layout_rects` returns only that pane's rect for the whole
pane area. The layout tree, split ratios, and sibling scroll positions survive
untouched, and closing the pane or switching workspaces clears the flag.

**Moving a pane swaps leaf ids, not tree nodes.** `LayoutNode::swap_panes`
exchanges the two `PaneId`s in place, so the tree shape and weights are
untouched, no minimum-size invariant can break, and the moved pane keeps its
cursor, tabs, and scroll while inheriting the target rectangle. Neighbours are
found from the rect cache by edge overlap, the same geometry used for focus.

**Panel selection is a layer above surface keys.** `AppState::focus` says which
surface owns the next key; `focus_mode` says whether that surface is merely
selected or entered. Startup and session restore select the explorer without
entering it, so plain arrows run `FocusPane` instead of moving the tree or the
caret. While selecting, `KeyMap::resolve` reads only the global scope: typing,
explorer shortcuts, plugin bindings, and paste are ignored. `Enter` runs
`EnterPanel`, `Esc` runs `LeavePanel`, and a mouse click focuses and enters in
one step. The explorer is outside the layout tree, so selection treats it as the
left column: Right enters the remembered pane and Left from a pane with no left
neighbour returns to the explorer. The terminal and AI panels keep their own
focus rules.

**A displaced focus falls back to the remembered pane.** When the explorer has
focus, `focused_or_first_pane` uses `Workspace::focus` (the last edited pane)
before any leaf, so opening a file from the explorer no longer jumps to the
first pane. That was the "two files always land in one pane" bug.

**Grab mode is an explicit mode because the chord is unavailable.** Terminals do
not reliably deliver `Ctrl+Shift`/`Ctrl+Alt` arrows across emulators, so `F10`
toggles a mode where plain arrows move the focused pane; `Esc` or `F10` exits.
The mode is rendered in the status bar and swallows other keys rather than
letting a stray keystroke edit text.

**Tabbed containers are a split mode, not a new node type.** `SplitMode::Tabbed`
keeps the same children and weights but shows one child and reserves
`TAB_BAR_ROWS` for the strip. Consequences that fall out of that choice: minimum
size becomes `max(child)` plus one row instead of a sum, separators are not
reported for tabbed splits, `split_pane` appends a tab (bounded by `MAX_TABS`),
and `cycle_tab` walks to the innermost tabbed ancestor before deciding. Tab strips
are computed into `UiState::tab_bars` together with pane rects, so rendering and
mouse hit-testing read one map.

**Pane geometry and tab strips are refreshed together.** `ui::refresh_panes`
recomputes both from the pane area; `App::refresh_layout_rects` delegates to it.
That keeps keyboard commands and mouse hit-testing consistent without waiting for
the next draw.

**Pane and explorer geometry are shared between rendering and input.**
`ui::pane::text_geometry` and `ui::overlay::explorer_geometry` compute the inner
area, tab row, gutter, and scroll offset once; the renderer and mouse handlers
both call them. A click therefore lands on the cell it visually points at, and a
layout change cannot desynchronize hit-testing from drawing. Document tabs inside
a pane share `ui::pane::document_tabs` and `tab_strip_geometry`: clicking a label
focuses that pane and activates the document, clicking `×` closes it, and an
overflowing strip reserves `‹` / `›` for one-tab scrolling while the wheel scrolls
it horizontally. `Pane::tab_scroll` is the stored offset; `tab_follow` keeps the
active tab visible until the user scrolls manually.

**Wheel scrolling moves the viewport, not the cursor.** `scroll_pane` clamps
`scroll_top` to `line_count - rows` and `scroll_left` to the widest visible line.
The next keyboard motion calls `ensure_cursor_visible`, which pulls the viewport
back to the cursor; that split is intentional so scrolling does not fight cursor
placement. When `line_count > rows`, `ui::pane::scrollbar_geometry` reserves the
last body column and maps `scroll_top` to a proportional thumb; rendering and
scrollbar hit-testing use the same track and thumb bounds, so a track click or
thumb drag lands on the documented fraction of the file.

**Double-click is a timestamp, not a window-system gesture.** `App` keeps the last
explorer row and its `Instant`; a second click on the same row within 400 ms opens
the entry. This keeps the behavior testable without a real terminal.

**Theme colors come from presets or files, resolved once at startup.**
`appearance.theme` first looks for `<config>/i3-editor/themes/<name>.toml`, then a
built-in preset, then falls back to `default` with the available names in the
message. A theme file may declare `base` to inherit a preset, and every field is
optional; unknown keys are rejected by `serde(deny_unknown_fields)` so a typo is
reported rather than ignored. Colors are parsed from `#rgb`, `#rrggbb`,
`indexed:N`, or names. The resolved palette lives in `AppState::theme`, so
rendering stays read-only. Text styles always set both foreground and background:
Ratatui writes the style it is given per cell, so a `Style::default()` span would
erase a themed background.

**Syntax highlighting is structural.** `syntax::tree` owns a tree-sitter parser
per document; Rust, Python, JavaScript/TypeScript, Go, C, PHP, Shell, TOML, YAML,
JSON, Dockerfile, and Markdown load their highlight queries once in a `LazyLock`.
`Document` hands every
insert and removal to the tree as an `InputEdit`, so the next frame reparses only
the changed region; the query cursor is bounded to the visible byte range.
Captures map to `TokenKind` by capture-name prefix, and numbers captured as
`constant.builtin` (Rust literals) stay `TokenKind::Number`. Markdown's block tree
is supplemented by the inline grammar for each visible `(inline)` node, the HTML
grammar for `html_block` nodes and inline `html_tag` nodes, the YAML grammar for
`minus_metadata`, the TOML grammar for `plus_metadata`, and the grammar named in
each visible fence's info string; those sub-trees are cached by byte offset and
cleared on every edit.
`SyntaxCache` also keeps the lexer's
per-line state as a fallback when a grammar or query is unavailable; filling
either during rendering is derived work and never changes document content.

**The terminal panel is a real PTY plus a VT100 model.** `shell::Terminals` owns
one `ShellPanel` per tab plus the active index; the panel is open while the
collection is non-empty. Each `ShellPanel` spawns `$SHELL` through `portable-pty`,
reads the master in a dedicated thread into an `mpsc` channel, and drains that
channel in the event loop (`pump_shell`) before each draw. Every shell is pumped
and resized; only the active tab is rendered and receives keys, wheel events, and
mouse reports. `vt100::Parser` turns bytes into a screen grid; rendering maps
cells (colors, bold, underline, inverse) onto the theme and places the terminal
cursor when the panel has focus. Resizing recomputes both the PTY size and the
parser grid, and the panel reserves rows before panes are laid out, so the
minimum pane size still holds. Dropping a `ShellPanel` kills and waits for its
child. The parser also tracks the program's mouse protocol mode and encoding;
while active, mouse events inside the panel body are forwarded as SGR, UTF-8, or
X10 reports gated by that mode, and the wheel no longer scrolls the local
scrollback. Scrollback is clamped to the configured limit, and `encode_key`
emits xterm CSI modifier parameters for navigation/function keys instead of
dropping Ctrl/Alt/Shift.

**Nothing modified is discarded without an explicit choice.** `Ctrl+Q` with
modified documents opens a prompt offering save-all/discard-all (discard only for
untitled buffers, which cannot be saved blindly); `F6` refuses to close a pane
whose tabs include modified documents, so no document becomes unreachable. Both
paths reuse the existing command/prompt machinery, so the guard is testable
without a terminal.

**Disk state is tracked, not assumed.** A document records the mtime and size it
saw at load or save. If the file changed underneath a modified buffer, `Ctrl+S`
opens a prompt offering `Overwrite with the buffer` or `Reload from disk`; the
write is deferred until the choice. Reload replaces the rope, drops undo history,
clears the syntax memo, and clamps cursors in every pane showing that document.

**Sessions are validated snapshots.** `src/session.rs` serializes workspaces,
layout trees (axis, tiling/tabbed mode, active child, weights), pane tabs, cursor,
and scroll to `session-<hash>.toml`, keyed by the workspace root, so two editors
in different projects keep their own layout. The run loop writes the same
snapshot every five seconds and on exit, so a crash loses at most the last few
seconds of layout. The write goes through `write_atomic` with a unique temporary
file and a directory flush, so two editors in the same config directory cannot
collide on a fixed `.tmp` name. A legacy `session.toml` from an older build is
read until the first save writes the per-root file. Restore only runs without a
CLI path when the saved root matches the current
directory. The snapshot is capped and validated first (version, workspace/pane/
document counts, split child and weight ranges, every pane referenced exactly
once); a failure is reported and the default workspace stays. Only files on disk
are restored, so untitled and scratch buffers never appear as empty documents.

**Self-update follows the release contract.** `--update` queries the latest
release, refuses to move backwards, downloads the platform archive plus its
SHA-256 file through `curl`, verifies with `sha2`, extracts with `tar`, and
installs by copying to a sibling file, setting mode 755, and renaming over the
canonical executable. The running process keeps its mapping until exit, and a
failure leaves the old binary intact. Only the executable changes.

**Theme switching is a runtime state change, not a restart.** `select_theme`
runs through the same command path as everything else: `Theme::names` merges
presets with `themes/*.toml`, `Theme::from_config`
resolves the chosen name, and `AppState::theme` is replaced. Rendering reads the
palette from state each frame, so panes, syntax, explorer, status bar, prompts,
and the terminal panel all switch together.

**Key bindings are data.** `KeyMap` holds three scopes (`global`, `editing`,
`explorer`). Resolution is prompt, panel selection (global only), entered
focused scope, global. Startup probes keyboard enhancement support and forces
the `safe` preset without it, naming the dropped actions in the status bar.
Conflicts and unknown names are reported with the config path and line, and a
binding cannot take a combination reserved for quit.

**Undo is an operation log with revisions.** Ropey has no history. Each `Edit`
records the char index and the text it inserted or removed; each `Batch` carries
cursor/scroll restoration plus `id`/`parent` revisions. `History` tracks `current`
and `saved`, so `Document::dirty` is derived from the revision position rather than
set blindly: undo back to the saved state clears the marker, redo restores it.
Depth is capped at 1000 batches, dropping the oldest so long sessions stay bounded.

**Cursor positions are char indices.** Byte offsets and display columns are
derived at the boundary by `editor::text`, which uses `unicode-segmentation` for
graphemes and `unicode-width` for cells.

**Prompts are one subsystem.** Quick open, find, replace, save-as, new file,
rename, delete, discard, and go-to-line all use `PromptState`. Candidate prompts
are ranked by Nucleo (`Pattern::parse` + `match_list`, smart case, path-boundary
bonuses); `keep_selection` preserves an arrow-key choice while the query narrows.
While a prompt is active it consumes every key except the quit binding, so a
dialog cannot leak input into a document.

**Watching is recursive per workspace root.** `watch::Watcher` owns the
recommended backend, a channel, and the set of paths it tracks. Each workspace
root is watched with `RecursiveMode::Recursive`; when the OS refuses that, the
watcher falls back to a non-recursive root watch and reports it once, and
`sync_dirs` then adds expanded directories. The config file's parent is watched
non-recursively so atomic config saves are seen. The event loop drains each
channel once per frame, drops `Access` events, and coalesces the rest: a visible
path rebuilds the explorer with its selection preserved by path, and each open
document whose file appears in the batch is checked with `disk_changed` — clean
buffers reload, dirty buffers only get a status message. The same batch clears
the quick-open cache, so the project is scanned once instead of once per prompt.
Events for ignored paths do arrive, because the root watch is recursive, and are
filtered when the tree is rebuilt rather than at watch registration.

**Find in Files is one worker per query.** `project_search::Task` receives the
cached quick-open list, reads each file, and streams `Message::Matches` batches
over a channel; an atomic flag cancels the previous worker when the query
changes, and a dropped receiver stops it at its next send. The app drains the
channel once per frame, appends labels to the prompt without fuzzy-refiltering
them (they are already matches), and jumps by converting line plus char column
into a document offset. Preview strings are capped to a window around the match
and reuse the current line's char buffer, so a very long line cannot multiply
1000 stored previews. The worker skips files above 1 MiB and invalid UTF-8, and
stops at 1000 matches.

**Replace in Files is the same worker plus one explicit writer.**
`group_by_file` collapses consecutive results per file for the preview list.
Typing never writes; `Enter` on the replacement field is the per-file
confirmation. A clean open buffer is rewritten as a single `Document::replace`
so undo crosses the save, then saved through the atomic path; a dirty buffer is
refused. Any other file is read, rewritten with the same `Matcher`, and replaced
atomically (`write_atomic`: sibling temp file, flush, rename, then a directory
flush; a refused rename is reported instead of truncating the file).

**Structure comes from the same grammars, parsed on demand.** `structure::symbols`
and `structure::folds` build a fresh tree with the language's tree-sitter grammar
when the user asks for a symbol list or a fold; rendering keeps its separate
incremental tree in `Highlighter`. Symbol rows carry tree-sitter byte columns,
converted to char offsets at the jump. The curated node-kind table is merged
with `definition.*` captures from the grammar's tags query where the crate
exports one (Rust, Python, JavaScript, TypeScript, Go, C, Lua); Shell, Markdown,
and TOML use the table alone. Rows are deduplicated by position and name, then
sorted by source position. Folds are inclusive line ranges stored on the
`Document`. Ordinary edits re-anchor them: an edit above shifts the range, a
header edit keeps it with a shifted body, and an edit that touches hidden lines
opens only that fold. Undo, redo, and full reloads clear folds; `session.toml`
stores them per file and `Document::restore_folds` clamps them to the current
line count. `ui::pane` renders only non-hidden lines and maps display rows back
through the same filter for the cursor, bracket highlights, and mouse
hit-testing.

**Large files have a read-only mode.** `Document::open_read_only` streams the
file with `Rope::from_reader` and enforces `MAX_READ_ONLY_BYTES` (256 MiB), so no
second string copy exists. `read_only` short-circuits every document mutator,
syntax spans, and fold toggles; saving and reloading return `Error::ReadOnly`.
`Command::edits_document` refuses editing commands at dispatch and names the
16 MiB limit in the status bar. `open_document` routes files above 16 MiB
through the `LargeFile` prompt; session restore reopens them silently. The LSP
pump skips read-only documents, and the status bar appends `[RO]`.

**One pane can hold several cursors.** `Pane.cursor/anchor` is the primary
selection; `Pane.extra` holds secondary carets and selections. `edit_ranges`
merges overlaps into ascending ranges, and `Document::replace_ranges` applies
them from the end while recording every remove/insert in one `History` batch, so
undo and redo cover the whole multi-cursor edit. `cursors_after` computes the
post-edit positions; single-range edits still take the incremental
`insert`/`remove`/`replace` path so tree-sitter updates stay minimal. Mouse
Alt-drag builds one selection per line through `Pane::column_selection`. Every
caret is rendered: the terminal owns one hardware cursor for the primary caret,
while `ui::pane` paints each secondary caret with reverse video at the same
visual row/column mapping used for clicks and wrapped movement.

**Soft wrap is a pure line-to-row mapping.** `text::wrap_ranges` splits a line by
display cells with a word-boundary preference; `text::visual_rows` maps document
lines to `VisualRow { line, start, end }`, skipping folds. Rendering, cursor
placement, mouse hit-testing, and vertical movement all consume that same list,
so wrapped rows cannot disagree between surfaces. Vertical movement does not
build the list for the whole document: `wrapped_vertical` wraps the cursor's line
and walks only the adjacent visible lines, one viewport step at a time. Wrapping
is enabled per document set (`editor.word_wrap`) and horizontal scrolling turns
off while it is active.

**Line endings are converted as a document edit.** `Document::convert_eol`
normalizes the rope to the requested ending, records the whole replacement in
one undo batch, and updates `Eol` so new lines and the next save use it. Normal
saves still write the rope verbatim, so untouched mixed endings survive.

**Lua plugins share one sandboxed state and a registry.** `plugins::Plugins`
loads the plugin directory into a `Lua` created with only the safe string/table/
math/utf8 libraries (`coroutine` is withheld because the instruction budget
cannot follow a Lua thread); `io`/`os` are added only by capability, and
`package` is never loaded. Each plugin gets API tables whose closures record
command ids, key combos, event hooks, and statusline hooks in a shared
`Registry`. Callbacks are Lua functions stored in a hidden table; invoking one
sets a per-call `__i3_ctx` snapshot (`path`, language, cursor, selections, and
an optional JSON `event` payload) that the read-only `editor` table reads.
Plugin tools registered through `tools.register` join the model tool registry as
`plugin__<name>`, are validated with the same argument-schema subset, and carry
a plugin-declared read/write/exec tier (default write) through the approval
resolver. The Lua callback receives a JSON argument table and may return a
string, nil, or `{content, is_error}`; the outcome feeds the normal tool result
path. `editor.event()` exposes the payload for the harness events `session_start`,
`turn_start`, `turn_end`, `tool_call`, and `tool_result`. A `tool_call` hook
that returns a non-empty string or `{block="reason"}` vetoes the call before
approval; `{arguments={...}}` replaces the arguments before approval, before
the next hook, and before schema validation, and the stored assistant tool call
is rewritten to match. Other returns are observational. A per-call instruction hook aborts past the
time budget, a depth counter stops re-entrancy, and repeated errors disable a
plugin. Reloading replaces both the Lua state and the registry, which unregisters
everything atomically. The watcher watches the plugin directory next to
`config.toml` and routes those events to `App::reload_plugins`.

**Git is a thin CLI adapter.** `git::tree_marks` parses `git diff HEAD -U0` hunk
headers into one marker per new-side line; untracked files are read and marked
added. `git::status` parses porcelain `XY` codes, `diff` returns unified text for
the read-only overlay, and stage/unstage/commit call `git add`, `git restore
--staged`, and `git commit`. `git::hunks` splits a single-file diff at `@@`
headers and reuses the file header for each patch; `git_stage_hunk` feeds one
patch to `git apply --cached`, and `git_unstage_hunk` adds `--reverse`. The hunk
picker is a selectable overlay over that list. `git::branch`, `git::branches`,
and `git::log` feed the read-only branch/log overlay; they handle detached HEAD
and the unborn-repository case. `git::pull` refuses uncommitted changes and uses
`--ff-only`; `git::push` uses the configured upstream. Both run with terminal
prompts disabled. `conflict::blocks` finds complete `<<<<<<<`/`=======`/`>>>>>>>`
groups; `App::resolve_conflict` replaces one block with ours, theirs, or both as
a single document edit, and `git_conflicts` opens a filtered status prompt.
`App::refresh_git_marks` schedules a marker pass for the documents shown in
panes, once per second and after open/save/git actions. The pass runs on a
worker thread (`git::MarksTask`) and costs two `git` invocations for the whole
set — one `status --porcelain` for untracked files and one
`diff HEAD --unified=0` split per path — so the UI thread only polls a channel in
`pump_git_marks` and redraws when the marks actually changed. Every helper
returns git's stderr/stdout on failure, which
the command path puts in the status bar.

**LSP is threads and channels, not a runtime.** `lsp::LspManager` owns one
`Server` per configured language. Spawning pipes a child's stdin/stdout; a reader
thread frames Content-Length messages into an mpsc channel; the UI thread drains
that channel in `App::pump_lsp` once per frame. Requests carry an id whose
`ReplyKind` lives in the server's pending map, so completion, hover, and
definition replies need no global dispatcher. `initialize` runs first; requests
sent before the response are queued per server and flushed once it arrives.
Documents compare a `Document::revision` counter with the last synced revision
and only materialize text when it changed, then emit
`didOpen`/`didChange`/`didClose`; `didChange` follows the server's
`textDocumentSync` capability. Incremental servers receive one contiguous
replacement range computed by common prefix/suffix in the old text, with
UTF-16 columns; full-sync servers receive the whole document, and `None`
suppresses changes. Positions convert between char offsets and UTF-16 columns at
the boundary. Completion replies carry the requesting document id and revision;
a reply whose revision or active document moved on is dropped, and an item's
`textEdit` range (or `InsertReplaceEdit.insert`) is applied as a replacement
instead of an insert at the cursor. Diagnostics are stored per document
id and rendered by the gutter and status bar. A server that fails to spawn is
marked failed and reported once, so edits never wait on a language server.
Pending requests carry a send timestamp: an unanswered `initialize` fails the
server after 60 s, and other requests are dropped after 15 s. Each pump handles
at most 512 messages per server, so a server that floods diagnostics cannot hold
a frame open. A closed pipe or a failed write marks the server dead: it is
dropped together with its queued requests and open documents, its diagnostics are
cleared through empty `Diagnostics` events, and one warning names it. `failed`
keeps it from being restarted this session. A test-only counter records every
buffer copy handed to a server, and its test fails if an idle document is
serialized again — the deterministic guard for the revision check. Changing the
workspace root or the `[lsp.*]` tables calls `LspManager::restart`, which drops
the old children and reopens the documents against the new root/config on the
next pump.

**Language-server installation is a separate background task.**
`lsp_install::PROVIDERS` maps the active file extension or filename to one
built-in provider. The installer first reuses a binary on `PATH`, otherwise it
runs rustup, creates an isolated Python virtualenv, invokes npm into
`<config>/i3-editor/lsp/<provider>`, or downloads a pinned Lua release with a
checksum check. npm/pip versions are pinned. A worker thread sends status and
completion events to `App::pump_lsp_install`; only the UI thread mutates config,
writes `lsp.toml`, and restarts `LspManager`. Explicit `[lsp.<name>]` entries are
never overwritten by the installer. `lsp_uninstall` removes only the managed
entry; downloaded files stay under `lsp/` for explicit cleanup. Filename
matching accepts exact names plus `*` prefix/suffix patterns.

**MCP is a separate JSON-RPC client.** `mcp::McpManager` owns one stdio child
or HTTP endpoint per configured `[mcp.<name>]` server. A reader thread frames
newline-delimited JSON-RPC messages for stdio; HTTP requests run in short-lived
curl workers and accept JSON or SSE response frames, carrying an
`Mcp-Session-Id` when the server returns one. `auth_token_env` supplies a
bearer token without putting it in config; `headers` adds explicit headers and
takes precedence for `Authorization`. `App::pump_mcp` drains events on
the UI thread. `initialize`
precedes `tools/list` and `tools/call`; pending requests carry timeouts, stderr
is kept in a bounded per-server log, and a crashed server is removed once.
Servers start only after the palette trust flow records the hash of command,
args, cwd, and env in `mcp_trust.toml`; a changed config prompts again. Tool
arguments are rendered as typed fields from the tool's JSON schema (with a JSON
fallback for nested values), every call has a confirmation prompt, and results
and stderr logs render in read-only overlays with no automatic buffer or shell
mutation. `resources/list`, `resources/read`, `prompts/list`, and `prompts/get`
feed palette menus and the same read-only overlay. The `native/mcp_resources`,
`native/mcp_resource`, `native/mcp_resource_templates`, `native/mcp_prompts`,
and `native/mcp_prompt` tools wait
on the same events; `App::pump_mcp` intercepts a matching event for the waiting
AI call, and a five-second expiry closes it as an error. `mcp_add` writes managed
server entries to `mcp.toml`; recent tool choices are kept in `mcp_recent.toml`
and sorted first. Those three files, and the trust record, are written
atomically with owner-only (`0600`) permissions, because a server entry can hold
an `Authorization` header.

**The AI assistant is a bounded worker loop, not a runtime.** `ai::spawn_chat`
writes the OpenAI-compatible request to a private temporary file and runs
`curl --config -`, keeping the API key out of argv while reusing the existing
TLS/network dependency. The worker returns through a channel; `App::pump_ai`
appends text or tool calls to the right-side `AiPanel`. Tool calls are resolved
against the configured MCP server/tool map, shown for per-call confirmation, and
executed through `McpManager`; their untrusted output is appended as a `tool`
message before the next request. The loop has no model-round cap;
`max_session_tokens` and `max_session_cost_usd` stop runaway tool loops when set.
Retryable HTTP/curl failures use bounded exponential backoff, and `Esc` cancels
the worker by killing its `curl` child or interrupting the backoff. Cancelling an active tool
call removes that MCP server process, because MCP has no mandatory cancellation
acknowledgement; the next question reloads its tools. The panel holds a question
until every trusted server reports a loaded tool list or is marked failed, so
the first request sees the tools it will offer. `ai::trim_plan` returns the
leading system messages, kept turns, and dropped turns; `ai::trim_messages` sends
system+kept and trims oversized non-user content. Turns are the drop unit, so a
tool call never leaves its result behind. With `compact_history` (default), a
request that would drop turns first runs one summary request over exactly those
turns, replaces them with a leading **user** `<conversation_summary>` context
message, and retries once; the summary usage counts toward the session budget.
`ai_compact_history` reuses the same summary path on demand for all turns but
the latest, then stops instead of issuing another model request. `AiConfig::summary_config`
activates `[ai] compaction_provider` in a clone, so compaction and branch
summaries can use a cheaper model while the main conversation keeps its active
provider; `subagent_config` does the same for `native/task` through
`[ai] subagent_provider`, and `vision_config` for requests containing image
parts through `[ai] vision_provider`. `ai_roles` renders those effective
models, the chat provider, and the fallback order without exposing keys.
`[ai] model_configs` and `[ai.providers.*]` `model_configs` key per-model
capabilities by model id; the active provider's entry wins over a top-level
entry. A declared `context_window` replaces `max_context_tokens` as the prompt
budget, `max_output_tokens` overrides the provider cap, `reasoning = true`
adds `reasoning_effort` (OpenAI), `reasoning.effort` (Responses), or a
`thinking` budget (Anthropic, omitted when `max_tokens` cannot exceed 1024 or
when tools are offered, because thinking blocks would have to round-trip), and
`input = ["text"]` refuses image parts. An omitted or zero field keeps the
provider defaults. With `[ai] idle_compact`, a completed foreground turn at 75%
of `context_limit()` triggers that manual path automatically once; it never
runs while a background objective is active.
Each request starts with two system blocks. The first is the static prompt:
workspace `SYSTEM.md`, else user `SYSTEM.md`, else the built-in harness prompt,
with workspace/user `APPEND_SYSTEM.md` appended. The second is project context:
the first existing root `AGENTS.md`/`CLAUDE.md` (16 KiB cap, opt-out
`[ai] workspace_rules`), nested `AGENTS.md`/`CLAUDE.md` from the active file's
directory chain (shallow to deep, at most eight files and 32 KiB), and
`MEMORY.md` (opt-out `[ai] workspace_memory`), each falling back to the user
config directory when the workspace has none. The
static block never moves when project text changes, preserving the provider's
prefix cache; files are re-read per request, so an edit applies to the next
turn. Session-only `ai_plan` appends a `<plan_mode>` block, filters tool
definitions to `read-only`, and `allow_ai_tool` rejects any non-read-only call
before it can prompt or run.
Explicit `@path` mentions in a question become `<context>` attachments through
the same workspace-bound reader, capped at eight and at
`max_tool_output_chars` each; a `:start-end` or `:line` suffix selects 1-based
lines before truncation. Automatic context then stays off for that turn.
Tool definitions are filtered by the `[ai]` allow/deny policy, and tool
annotations drive the read-only/write/destructive label in the confirmation.
`ai::approval` maps capabilities to read/write/exec tiers; `[ai] approval_mode`
decides which tiers run automatically. `a` records a session grant keyed by
`server`, `tool`, and the exact `path`/`cwd` target (empty for a tool-wide
grant); `A` persists the same key in `<config>/i3-editor/approval_grants.json`
with `0600` permissions. `d`/`D` grant the parent folder for the session or
across sessions, and the resolver matches every ancestor of a concrete path.
`ai_approvals` lists remembered keys, `ai_forget_approval` removes one, and
`ai_forget_approvals` clears the file. Restricted
folders force a prompt even under a session or remembered grant, and unknown or
unannotated tools default to exec. Tool arguments are checked before queueing
against the declared schema: required/type (including type lists), enum/const,
oneOf/anyOf/allOf/not, string length/pattern, numeric bounds, array bounds and
uniqueness, object property counts, and `additionalProperties`; a malformed
call becomes one `tool` error result instead of reaching the executor. Every call closes with
exactly one tool result; failures, denials, cancellations, invalid arguments,
and repair placeholders carry `is_error` in the stored message. Anthropic maps
that to `tool_result.is_error`; the OpenAI wire body strips it. `ai_attach_image`
reads a workspace PNG/JPEG/GIF/WebP up to 6 MiB, base64-encodes it, and keeps it
as a pending typed part; user messages then send `image_url` data URIs (OpenAI),
`input_image` (Responses), or base64 `image` blocks (Anthropic). MCP image
content under 8 MiB is stored as a typed part; Anthropic tool results carry a
base64 image block, while OpenAI and Responses flatten tool images to a text
descriptor because tool-result messages cannot carry images. Context trimming
elides image payloads first. Resource text is inlined, blobs/resource links/audio become
bounded descriptors, and `structuredContent` is appended as JSON. MCP results carry the AI call id so a late result cannot
satisfy a newer call. The last provider prompt-token count adds context
pressure: at 90% of `context_limit()` the next trim budget drops to 75%, so
whole turns are compacted before an over-limit request is sent. Results above
`max_tool_output_chars` are written under the config `ai_output/` directory and
replaced with a preview plus an id; `native/read_output` reads them by id.
`ai::request_body` selects the wire dialect from `[ai] api_format`: OpenAI
keeps `/chat/completions`, bearer auth, OpenAI tool definitions, and `[DONE]`
SSE; `responses` uses `/responses`, `instructions` for system text, flat
`function` tools, `function_call`/`function_call_output` items, and
`response.output_text.delta`/`response.function_call_arguments.delta`/
`response.completed` SSE events; Anthropic uses `/messages`, `x-api-key` plus
`anthropic-version`, a top-level system string, `tool_use`/`tool_result`
content blocks, `max_tokens`, and its
`message_start`/`content_block_delta`/`message_stop` SSE events. Models marked
`reasoning = true` adds `reasoning_effort` (OpenAI), `reasoning.effort`
(Responses), or a `thinking` budget (Anthropic, only when the request carries no
tools). It also drops `temperature`. Replies are normalized back to the OpenAI-shaped `Reply` so the
conversation, session log, and provider switching stay dialect-independent.
Read-only `native/git_status`, `native/git_diff`, and `native/git_log` reuse the
editor's git adapter with `GIT_OPTIONAL_LOCKS=0`; the subagent receives the same
tools. Write-capable `git_stage`/`git_unstage` are synchronous write-tier tools;
`git_commit` runs through `git::CommandTask` on a worker and is exec-tier, so it
prompts and can be cancelled like verify. Commit never stages implicitly, and
unstage falls back to `git reset -- <path>` when HEAD is unborn.
`native/lsp_diagnostics` reads the diagnostics already published for open
documents; it does not send an LSP request, so it cannot block the UI.
When a request exhausts retries before any streamed text, `App::try_ai_fallback`
walks `[ai] fallback_providers` in order, activates the first unused named
provider, and restarts the same conversation request; the switch is session-only
and partial streams never fall back. `native/lsp_hover`, `native/lsp_definition`, `native/lsp_declaration`,
`native/lsp_type_definition`, `native/lsp_references`,
`native/lsp_implementation`, `native/lsp_symbols`,
`native/lsp_workspace_symbols`, `native/lsp_code_actions`, and
`native/lsp_workspace_diagnostics` resolve an open document and queue one server
request; symbols uses `textDocument/documentSymbol` without a position, while
workspace symbols sends `workspace/symbol` through the active document's
server; code actions sends `textDocument/codeAction` and returns titles/kinds,
and apply-code-action applies a matching inline `changes` edit only to the
approved file; workspace diagnostics sends `workspace/diagnostic` and returns
path/severity lines; `pump_lsp` intercepts the matching event before the UI handlers,
finishes the waiting AI tool, and a five-second expiry closes the call as an
error.
`native/memory_read` reads the workspace `MEMORY.md`; `native/memory_write`
appends or replaces it atomically under the 16 KiB instruction cap and the
write approval tier. `ai_note` is the user-facing append path and never calls
the model. `native/task` spawns `ai::subagent::SubagentTask` on a worker thread
with a fresh conversation, its own round/token budget, and read-only native
tools by default; `native/tasks` spawns up to four such workers in parallel and
aggregates their reports under one waiting call; `allow_write` adds `write_file`/`edit_file` to that tool list
but the task call remains destructive-tier and the writes are not in the
editor's undo history. It emits round/tool progress through an mpsc channel, and
the parent receives one text result through the same `waiting` call id path as
verify/check. `ai_parallel_objectives` uses the same workers for up to four
dependency-ready objectives, records each status, and appends one
`<objective_reports>` user context message when the batch finishes.
With `persist_history`, the conversation is an append-only
`<config>/i3-editor/ai/<name>-<hash>/session.jsonl`, scoped by the canonical
workspace root; `history.json` sits beside it and the old global files migrate
on first open. `apply_active_root` cancels an active turn while the old root is
still current, then clears transient AI state and reloads the new workspace.
Each session entry has an id and parent id, load
walks back from the last entry to rebuild the active branch, a compaction entry
clears earlier messages and replays its summary as user context, and a
malformed tail is skipped. `Session::fork` moves the active leaf to an older
entry and returns its path; the next message appends after that entry, so the
old continuation remains in the file but stops being active. `ai_branches`
lists message entries with message-parent depth for tree indentation and routes
the selected id through that fork.
`ai_compact_session` archives the active JSONL, writes a one-snapshot session
that preserves the current messages, and leaves branch history in the archive;
`ai_restore_session` lists those archives and swaps the selected one back in
after archiving the current log, so the restore itself is reversible.
`ai_new_context` rotates the current log first, then clears the active snapshot
and history, leaving the archived branch available for restore.
`ai_import_session` reads a workspace JSONL file with the same header/entry
format, caps it at 8 MiB, 2000 messages, and 1 MB of message text, archives the
current conversation, then rebuilds the active branch from the imported file.
`ai_export_session` copies the active JSONL to a new workspace path and refuses
to overwrite an existing destination. `ai_session_info` reports the session
path, entry/message/label/compaction counts, file size, archive totals, and the
live conversation length. `ai_find` scans message text and serialized tool-call
arguments case-insensitively and renders at most 100 role-tagged snippets.
`ai_find_sessions` applies the same scan to the active session and every
archive, recording the source file name per hit. Cleanup
removes `.jsonl.archive` files after 30 days. `ai_label`
appends a label entry targeting the last non-label entry; the latest label wins
and empty text clears it. When the selected entry leaves messages behind, one non-streaming summary request over
that abandoned path is appended as a user `<branch_summary>`; failure still
forks without it.
`ai_checkpoint` records the conversation length and current session entry;
`ai_rewind` forks back to that entry (or truncates in memory without history)
and appends one user `<checkpoint_report>` message, so exploratory turns leave
the active path without losing the file. Compaction, clear, and branch forking
clear the checkpoint. `ai_history.json` keeps the transcript and remains the
fallback when the session log is absent. `ai_export` renders the transcript and
normalized conversation to a timestamped Markdown file under
`<config>/i3-editor/exports/`. `ai_cleanup` applies fixed retention: spill
`.log` files older than 14 days, `.jsonl.corrupt` files older than 30 days, then
empty workspace buckets. Workspace skills are discovered from
`skills/<name>/SKILL.md`, then `.agents/skills/`, then `.claude/skills/`;
the first name wins. Only name, description, and path enter the dynamic system
block, the header is read up to 8 KiB, and the body is read on demand. The
candidate list is cached per root by path, size, and mtime, so a changed or new
`SKILL.md` refreshes it. Streaming tool-call
fragments update one preview line per call, removed when the final reply
arrives.
Each decision and result is appended to `<config>/i3-editor/audit.jsonl` with
redacted arguments. Every model request also appends one `model_request` record
(round, model, sent/original message counts, estimated tokens, latency, stop
reason, actual usage, tool-call count) without message content; `ai_trace` reads
the audit tail and formats the latest records. The panel width comes from
`[ai] panel_width`; palette commands copy/clear it, and the title reports
estimated context plus actual provider prompt/completion usage. Optional
per-million input/output prices add a session cost estimate.
`max_session_tokens` and `max_session_cost_usd` stop
the next model request when actual usage reaches the configured cap. MCP
trust is still checked before a server starts. Built-in `native/read_file` and
`native/edit_file` tools add a workspace-root boundary, a file snapshot,
six-hex line hashes, and atomic writes; dirty open buffers are rejected and
clean buffers reload after an edit. `native/list_dir` renders the bounded,
ignore-aware workspace tree, and the dynamic system block names the root so
paths in tool calls are unambiguous. `native/search` walks with `ignore` and
matches per-line regexes without spawning `grep`. The AI composer resolves an
`@path` token against the same quick-open index and draws a bounded fuzzy picker
above the input row; accepting one rewrites only the path, leaving a `:range`
suffix intact. Native edit and write plans render a
compact diff before confirmation, and successful operations push an undo record;
`ai_undo_edit` restores or removes the file only while the post-edit snapshot
still matches. `native/todo` replaces a pinned checklist above the composer:
each item carries text, done, and an optional phase, the panel groups phases
with done/total counts, caps the block at 10 rows, and subtracts those rows
from the transcript. The tool is read-only tier and the list is per
conversation, cleared by `ai_clear` or a new context.
Rust edits in a Cargo workspace start a background `cargo check
--message-format=short` (20-second timeout); its output is appended to the edit
result before the next model turn. Configured `[ai.verify.<name>]` entries add
one `native__verify` tool whose schema embeds the configured names; the model
selects a name, never a command line. `native::VerifyTask` runs the executable
directly without a shell, with the workspace as cwd and the MCP environment
allowlist, kills it on timeout or cancellation, and caps the combined
stdout/stderr before the result enters the conversation. `sandbox = true` wraps
the command with macOS `sandbox-exec` or Linux `bwrap`, denying network and
limiting writes to the workspace and temp directories; a missing wrapper fails
the call instead of running unsandboxed. MCP servers are not covered by this
wrapper.

**Code-mode scripts run in a resumable sandboxed pass.** `native/code` hands
the Lua source to `ai::codemode::run_with` on a worker thread; `mlua` exposes
`tools.<name>({...})` and the `codemode` table, while `io`, `os`, `package`,
shell, and network access are absent. The pass is bounded to 64 KiB of source,
64 MiB of Lua memory, 128 tool calls, 16 writes, 200 collected log lines, and a
5 second Lua run budget that is extended by time spent inside tools or waiting
on an MCP reply; `[ai] code_only` narrows the offered native catalog to
`native/code` while MCP and plugin tools keep their own allow/deny policy.
Native read-only tools run in the worker; host-answered tools run on the UI
thread through the `CodeEvent::Host` channel, and LSP, `mcp_resources`,
`mcp_resource`, `mcp_resource_templates`, `mcp_prompts`, `mcp_prompt`,
`git_commit`, configured `verify`, `task`, and `tasks` requests complete through
their existing pumps, while MCP tools come from one trusted, allowed catalog
loaded at pass start. Configured
`[ai.verify.<name>]` names register `tools.verify({name=...})` only when the
native/verify policy allows them and the pass is not in plan mode; its schema
and names appear in `codemode.search`/`codemode.describe`. Read-only MCP tools
run immediately;
native writes, host writes, and MCP write/destructive tools call the UI policy
(`ai_code_write_allowed`), which rejects writes in plan mode and background
agents and otherwise uses the same approval grants as direct tools.
`codemode.join` validates a batch of read-only native, host, or MCP calls
before charging the call budget, sends MCP calls without waiting, and returns
ordered results. `codemode.step` records one value for replay and forbids
writes; `codemode.run` loads named snippets from `<config>/i3-editor/codemode`
then `<workspace>/.i3-editor/codemode` (project wins, 64 snippets, 64 KiB
each, nesting 8). `print` lines stream to the panel immediately.

A write that needs approval stops the pass and stores `Pending` on the
`Execution` (`server`, `tool`, `target`, canonical `arguments`, capability, and
call fingerprint). Approving resumes by re-running the script; recorded tool
steps and `codemode.step` values are replayed instead of repeating side
effects, and a changed tool, target, or arguments fails with a replay
divergence. The worker reports each actually executed call through the audit
closure, which appends a `code_call` record with tool, target, outcome, and up
to 500 characters of error detail; replayed calls are not re-audited or
counted. `Execution` tracks writes, calls, MCP calls, and accumulated Lua
milliseconds across passes. With `persist_history`, a paused run is stored in
the workspace AI directory as `ai_codemode.json` (mode 0600, 1 MiB cap,
expires after 7 days) and the newest 20 history rows in
`ai_codemode_history.json` (same permissions and cap); `ai_code_history`,
`ai_code_rerun`, and `ai_code_rollback` use them. Native file writes are
pushed onto `native_undo` and recorded in `CodeRollback`; rollback refuses
unless `native_undo` ends with exactly those `(raw path, after snapshot)`
entries, then reverts them in reverse and reloads open buffers. Host and MCP
writes have no file undo.

Non-Rust edits to an open document with a
configured LSP server wait up to five seconds for fresh diagnostics and attach
them to the tool result.
The AI request uses SSE by default: `ai::stream` reads delta events from curl
and `App::pump_ai` appends them live, while non-SSE responses fall back through
the same reply parser. The AI transcript is pre-wrapped to the panel width and
scrolled in visual rows; headings and bold use the theme accent, inline code
uses the string color, and fenced blocks are lexed with the language named in
their info string so code keeps syntax colors. The input is also wrapped, grows
to six rows, and accepts `Shift+Enter` or `Alt+Enter` newlines. No harness path
edits an editor buffer directly or applies an unconfirmed patch.

**File operations follow the focused surface.** `duplicate_file`, `copy_path`,
and `reveal_in_terminal` take the explorer row when the explorer has focus;
otherwise the active document's path wins, with the explorer row as fallback.
Duplication writes a sibling `name copy` file inside the workspace root and
refreshes the tree, copying a path never renames anything, and reveal starts a
shell in the target directory without changing the workspace root. Workspace
names persist in `session.toml`; terminal titles live on `ShellPanel` and reset
with the shell.

**Search history is per surface and lives outside config.** `SearchHistory`
stores the last 50 submitted queries for Find, Find in Files, Replace, and
Replace in Files plus the shared search options in `history.toml`. Prompt state
copies the list for its surface; a successful submit pushes the query, and
`Alt+Up`/`Alt+Down` walks it. The list is boxed in `PromptState` so `InputMode`
stays small.

**Help is derived from the resolved keymap.** `help` walks the global, editing,
and explorer binding maps and the palette command list at open time, so it shows
`config.toml` overrides and the safe preset without a second source of truth.
The command palette uses the same maps through `KeyMap::active_binding`, drawing
the focused-scope binding (or the global fallback) at the right edge of each row.

**Scratch buffers are ordinary documents without a path.** `new_scratch` creates
`Document::empty(id, None)`, so editing, undo, Save As, and lua hooks all use the
existing paths; session snapshots and crash recovery skip documents without a
path. Session autosave keeps a path and a five-second clock on `App` and reuses
`session::save_to` for both autosave and exit.

**Terminal directories are separate from workspace roots.** `Workspace` stores
`terminal_dir`, initialized to the root, changed by `workspace_terminal_dir`, and
persisted in `session.toml`. A root change follows into `terminal_dir` only when
the terminal directory still pointed at the old root.

**Each workspace owns a root and a watcher set.** `Workspace.root` is persisted
in `session.toml`. `AppState` keeps one explorer for the active workspace;
switching rebuilds it from the target root and clears the quick-open cache.
`App.watchers` holds one recursive watcher per workspace id, so a change in any
subdirectory reaches the loop without per-directory registration. Ignored and
hidden paths are filtered before an explorer rebuild but still reach open
buffers. When the OS refuses a recursive watch, the watcher falls back to the
root plus expanded explorer directories and reports one warning. The loop drains
all watchers, coalesces paths, and only rebuilds the explorer when the event came
from the active workspace. Open buffers react to their own paths regardless of
workspace. `Watcher::drain` keeps the two signals a raw queue carries beyond
paths: a backend error becomes one status message, and a `Flag::Rescan` event —
what inotify and FSEvents emit when their queue overflows — rebuilds the
explorer, drops the quick-open cache, and rechecks every open buffer against the
disk, because the dropped events are unknown. A second non-recursive watcher
covers the parent directories of open
documents outside every workspace root; `sync_external_watcher` adds and removes
those directories as documents open and close, and drops the watcher when none
remain.

**Quick open is a cached index, not a walk per invocation.** The first request
scans the workspace with the same `ignore` rules as the explorer, caps the list
at 50,000 paths, and stores whether it truncated. Active-workspace watcher events
insert, remove, or prefix-remove paths without another scan; a directory that
moved in without child events and a `.gitignore`/`.ignore` change drop the cache
so the next request rescans. Switching workspace or toggling hidden files drops
the cache as well.

**Crash recovery is a swap directory, not a journal.** Every editor instance
claims its own subdirectory of `<config>/i3-editor/swap/`, named from its pid
and start time and guarded by an advisory lock, so instances never prune or
clear each other's swaps. `recovery::write_to` writes each dirty document into
that subdirectory through `tempfile` + rename, keyed by the hex-encoded path,
and deletes swaps for clean documents; the event loop runs it at most once per
second. The disk state (mtime and size) the buffer was based on lives in a
`.stamp` sidecar, so the swap payload stays plain buffer text that an older
build can still read after a downgrade. Startup adopts swaps from directories
whose lock it can take (the owner
is gone), leaves running instances alone, and replays the rest into
`Document::restore` (fresh undo history, dirty flag), attaches recovered buffers
as tabs, and prompts per file: save, reload, or keep. The recorded stamp is
restored too, so saving a recovered buffer asks whenever the file moved on after
the buffer's last load or save — not merely after the last swap write. A
graceful exit removes only its own subdirectory.

**Rendering is read-only and demand-driven.** `ui::render` takes `&AppState`.
The only mutation before a draw is `compute_layout`, which fills the rect cache.
A pane builds its visible rows from `Document::line_len` without materializing
lines it does not draw, and its gutter severity index once per draw instead of
scanning every diagnostic per row.
The event loop sets `App.dirty` on input, shell output, watcher events, LSP
traffic, search batches, and due Git refreshes; it draws only when that flag is
set, then clears it. The idle poll is one second when no shell, search, or LSP
needs a faster cadence.

**Read-only overlays own the mouse as well as the keyboard.** Help, diff, log,
MCP, and the hunk picker consume wheel and click events before shell forwarding
and pane hit-testing. The wheel scrolls the overlay's own offset; a click is
swallowed. Without that gate, interacting with a modal overlay would move the
cursor in the buffer underneath. Completion and hover popups are not modal and
keep their existing routing.

**Terminal cleanup does not depend on a clean exit.** Ratatui installs a panic
hook; `terminal.rs` chains its own hook to leave bracketed paste, mouse capture,
and keyboard-enhancement flags. `signal-hook` restores the terminal on SIGINT,
SIGTERM, and SIGHUP. `signal-hook` is the single dependency beyond the stack
listed in `MASTER.md`; it exists because a signal-killed editor otherwise leaves
the terminal unusable.

**Dirty documents are never dropped implicitly.** Closing a dirty document opens
a discard prompt. Closing a pane whose tabs include modified documents is
refused with a message, so no buffer becomes unreachable, and closing a
workspace with unsaved changes is refused the same way. Quit always opens a confirmation prompt:
clean sessions offer Quit/Cancel, dirty sessions add Save all/Discard all.

**Supported run targets are macOS and Linux.** Windows is not built or released:
the repository carries no Windows CI job, release asset, keyring backend,
`APPDATA` config path, or `%COMSPEC%` shell fallback. `windows-sys` remains in
`Cargo.lock` only through transitive platform crates (`notify`, `portable-pty`,
`tempfile`).

## Data flow

```text
KeyEvent ──► KeyCombo ──► prompt / scope resolution ──► Command
                                                         │
                                                         ▼
                                              Command::apply (dispatch)
                                                         │
                            ┌────────────────────────────┼───────────────────────┐
                            ▼                            ▼                       ▼
                      Document::insert            layout mutation         workspace ops
                            │                            │                       │
                            └──────────────► AppState (rect cache refreshed) ◄───┘
                                                         │
                                                         ▼
                                              ui::compute_layout + ui::render
```

## Testing

- Editor: mutation, coalescing, undo/redo round trip, EOL preservation, and
  `proptest` random insert/remove/replace sequences that undo back to the
  original and redo back to the final text.
- CLI: `assert_cmd` process tests for version/help, unknown options, mode/path
  conflicts, and `--dump-keymap` without a TTY.
- PTY smoke: `portable-pty` + `vt100` drive the real TUI through type, save,
  confirm quit, and assert the file bytes.
- Text: grapheme motion (combining marks, ZWJ), word motion, cell widths, clipping.
- Layout: proportional splits, min sizes, nesting, collapse, separators.
- Workspaces: switching, closing, last-workspace guard.
- Keymap: parsing, normalization, scope shadowing, bad-override reporting.
- Rendering: `TestBackend` snapshots of the full frame, nested splits, tiny
  terminals, prompt overlays.
- Dispatch: typing, undo, save, cut/paste, split/close, workspace round trip,
  replace-all, focus movement, split rejection at minimum size.
