# Data model

Types as implemented. Invariants are enforced by the constructors and the tests
listed in `ARCHITECTURE.md`.

## Identifiers

`DocumentId(u64)`, `PaneId(u64)`, `WorkspaceId(u64)`. Monotonic counters in
`state::Ids`; ids are never reused, so a stale reference cannot silently point at
a new object.

## Document — `src/editor/document.rs`

| Field | Meaning |
|---|---|
| `id: DocumentId` | Stable identity |
| `path: Option<PathBuf>` | `None` for an unsaved buffer |
| `rope: Rope` | Text, always LF internally |
| `dirty: bool` | Modified since load/save |
| `eol: Eol` | `Lf` or `Crlf`, applied on write only |
| `history: History` | Undo/redo log |
| `syntax: RefCell<SyntaxCache>` | Derived lexer state per line; invalidated from the edited line |
| `disk_modified: Option<SystemTime>` | Mtime seen at the last load/save, for conflict detection |
| `disk_len: u64` | Byte length seen at the last load/save |

Invariants: line endings are normalized on load and restored on save; the rope
stores tabs literally, expansion is a render concern.

## History — `src/editor/history.rs`

`Edit::Insert { char_idx, text }` / `Edit::Remove { char_idx, text }` and
`Batch { edits, cursor_before, cursor_after, scroll_before, id, parent }`.

- `char_idx` is a Rope char index, never a byte offset.
- Undo applies inverses in reverse order; redo reapplies forward.
- Insert runs coalesce while consecutive, contiguous, newline-free, and less than
  300 ms apart. Any other operation breaks the run and clears the redo stack.
- Batches form a chain: pushing a batch records `id`/`parent` and sets
  `current = id`; undo restores `current = parent`; redo returns to `id`.
  `mark_saved` stores the current revision, so `is_modified()` answers whether the
  buffer differs from the last save. `MAX_BATCHES = 1000` bounds memory.

## Pane — `src/state.rs`

`tabs: Vec<DocumentId>`, `active: Option<DocumentId>`, `cursor: usize` (char
index), `anchor: Option<usize>` (selection anchor), `scroll_top: usize`,
`scroll_left: u16` (cells), `target_col: Option<usize>` (vertical-motion goal).

Invariant: `active` is always present in `tabs` when a tab is open; selection is
`min(anchor, cursor)..max(anchor, cursor)`.

## Layout — `src/workspace/layout.rs`

`LayoutNode::Pane(PaneId)` or
`LayoutNode::Split { axis, mode, active, weights, children }`.

- `mode: Tiled | Tabbed`. Tiled shares the area along `axis`; Tabbed shows only
  `children[active]` and reserves `TAB_BAR_ROWS` (1) for a tab strip.
- `weights.len() == children.len()`, each `1..=100`.
- Tiled children count is 2..=`MAX_CHILDREN` (4); tabbed children count is
  2..=`MAX_TABS` (8). Both collapse when one child remains.
- `active < children.len()`; removal and collapse re-clamp it.
- A split is only created when every resulting pane can satisfy the minimum on
  the split axis. For tabbed containers the minimum is `max(child)` plus the bar
  row on `TopBottom`.
- `SplitAxis::LeftRight` maps to `Direction::Horizontal`,
  `TopBottom` to `Direction::Vertical`.
- `TabStrip { path, rect, leaves, counts, active }` is derived per frame by
  `tab_strips`, never stored in the tree.

## Workspace — `src/workspace/mod.rs`

`id`, `name`, `layout: LayoutNode`, `focus: PaneId`. `focus` remembers the pane
to restore when the workspace becomes active again.

`WorkspaceManager { workspaces: Vec<Workspace>, active: usize }` — cannot close
its last workspace.

## AI code-mode — `src/ai/codemode.rs`

`Execution` is one script across passes: `id`, `code`, `paused:
Option<Pending>`, `origin`, replay `steps`, captured `step` values, `writes`,
`calls`, `mcp_calls`, `elapsed_ms`, and process-local `applied` write
fingerprints (`#[serde(skip)]`). `Pending` carries the `server`, `tool`,
`target`, canonical `arguments`, capability, and call fingerprint of a write
awaiting approval.

`CodeHistoryEntry` is the newest-first copy of a finished run (`status`,
`writes`, `calls`, `mcp_calls`, `millis`, `at`, `code`, `origin`).
`AiPanel` owns the live `code_run`, the rollback record `code_rollback`, the
20-row `code_history`, and the last source kept for `ai_code_snippet`.
`CodeRollback` stores the execution id plus `(raw path, after snapshot)` pairs
in application order.

Invariants: a resume re-runs the whole script and requires recorded `steps` and
`step` values to match; replayed calls do not increment `calls`/`mcp_calls` and
are not audited again. `writes` counts applied writes, while host and MCP
writes have no file undo. `CodeRollback.writes` must be the suffix of
`native_undo` before rollback proceeds. With `persist_history`, the paused run
is `ai_codemode.json` and the history is `ai_codemode_history.json` in the
workspace AI directory, both mode `0600` and capped at 1 MiB; paused runs
expire after 7 days. Snippets load from `<config>/i3-editor/codemode` then
`<workspace>/.i3-editor/codemode`, with the project name winning.

## Application state — `src/state.rs`

| Field | Purpose |
|---|---|
| `should_quit` | Loop exit |
| `explorer` | Tree rows, selection, filters |
| `documents: HashMap<DocumentId, Document>` | Buffers |
| `panes: HashMap<PaneId, Pane>` | Viewports |
| `workspaces` | Layouts and active index |
| `focus: Explorer \| Pane(PaneId) \| Shell` | Input target |
| `mode: Normal \| Prompt(PromptState)` | Input routing |
| `keymap: KeyMap` | Three binding scopes |
| `ui: UiState` | Rect cache, status message |
| `config: AppConfig` | Parsed TOML |
| `ai: AiPanel` | Transcript, conversation, approvals, and code-mode run/history state |
| `theme: Theme` | Resolved color palette |
| `ids: Ids` | Id counters |
| `warnings: Vec<String>` | Config and keymap problems |
| `clipboard: String` | Internal clipboard |
| `search: Option<Search>` | Query, match positions, current index |
| `fullscreen: Option<PaneId>` | Pane shown over the whole pane area |
| `moving: bool` | Grab mode: arrows move the focused pane |
| `shell: Option<ShellPanel>` | Bottom terminal panel; dropping it kills the shell |
| `themes_dir: PathBuf` | Directory scanned for `<name>.toml` themes |
| `config_path: Option<PathBuf>` | Config file rewritten when the theme changes |

## Shell panel — `src/shell/`

`ShellPanel` owns the PTY master, the writer, the child, an `mpsc` receiver fed by
a reader thread, and a `vt100::Parser`. Invariants: parser size equals the last
PTY size, `scrollback` equals the model's scrollback offset, and `poll_exit`
reports a child exit exactly once. `encode_key` maps crossterm key events to the
bytes a terminal would send; the panel is never rendered while `AppState::shell`
is `None`, and dropping it kills the child.

## Theme — `src/theme/`

`Theme` holds the UI palette (`background`, `foreground`, `current_line`,
`selection`, `gutter`, borders, tabs, status bar, explorer, prompt border) plus
`SyntaxColors` for `keyword`, `string`, `comment`, `number`, `function`,
`type_name`, `constant`, `operator`, and `punctuation`. Presets are code; files
are `<config>/i3-editor/themes/<name>.toml` parsed into `ThemeFile`, where every
field is optional and `base` names a preset to inherit. Unknown keys are errors by
design, and each bad color value is reported while the inherited value survives.

## Syntax — `src/syntax/`

`Language::from_path` maps a file extension to one of Rust, Python,
JavaScript/TypeScript, Go, C, Shell, TOML, JSON, Markdown, or `Unknown`;
`Language::from_tag` does the same for a Markdown fence info string.

`line_spans(language, line, state)` returns `Span { start, end, kind }` with char
offsets inside the line plus the `LexState` for the next line. `LexState` is
`Normal`, `BlockComment { depth }`, `String(Quote)`, or
`Fence { marker, len, language }`. `TokenKind` is the color key used by `Theme`.
`Document::syntax_spans` fills a memo of per-line start states, so state is
preserved across edits with work proportional to the lines requested.

## Prompt — `src/input/prompt.rs`

`kind: PromptKind`, `fields: Vec<String>` (0, 1, or 2), `active`,
`cursor` (char index), `candidates` + `filtered` + `selected`, `target` path, and
`document` id for the discard prompt. `filtered` holds candidate indices ranked by
Nucleo for the current input; `keep_selection` marks an arrow-key choice so typing
keeps it while it still matches. Field count is a property of the kind, so a
confirmation prompt has no text input.

## Keymap — `src/input/keymap.rs`

`KeyCombo { code: KeyCode, mods: KeyModifiers }` normalized so that uppercase
characters carry `SHIFT` and `BackTab` drops it. `KeyMap { global, editing,
explorer }` maps combos to `Command`. Resolution: prompt, focused scope, global.

## Session — `src/session.rs`

`Session { version, root, active, show_hidden, documents: Vec<PathBuf>, workspaces }`
is written to `<config>/i3-editor/session.toml`. Each workspace stores a `Node`
tree (`pane { index }` or `split { axis, mode, active, weights, children }`), one
`PaneSession` per pane (`cursor`, `scroll_top`, `scroll_left`, `tabs`, `active`),
and the focused pane index. `tabs`/`active` reference the global `documents` list.
Restore validates every bound before replacing `AppState` panes and workspaces.

