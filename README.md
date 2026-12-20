# i3-editor

A keyboard-first terminal text editor written in Rust: file explorer, document
tabs, panes, and workspaces, plus language servers, Git, workspace skills, and
an approval-gated AI harness, all inside the terminal.

Built with Ratatui + Crossterm, with a Ropey text buffer and a grapheme-aware
cursor. Configuration lives in TOML.

[![ci](https://github.com/afi3/i3-editor/actions/workflows/ci.yml/badge.svg)](https://github.com/afi3/i3-editor/actions/workflows/ci.yml)

![i3-editor demo](docs/demo.gif)

## Documentation

- [Manual](README.md) — install, keys, configuration, and tool reference
- [Architecture](ARCHITECTURE.md) — modules and design decisions
- [Data model](DATA-MODEL.md) — core and code-mode state types
- [Specification](SPEC.md) — `MASTER.md` mapping and deltas
- [Roadmap and release notes](ROADMAP.md)
- [Landing page](https://afi3.github.io/i3-editor/)

## Install

macOS (Intel and Apple Silicon) and Linux (x86_64 and aarch64):

```bash
curl -fsSL https://raw.githubusercontent.com/afi3/i3-editor/main/install.sh | sh
```

Windows is compile-checked in CI but not supported and not released; the
Unix-only tests are gated, and the sandboxed verification commands need
`sandbox-exec` or `bwrap`.

The installer downloads the release asset for your platform, verifies its
SHA-256 checksum, and puts `i3-editor` in `~/.local/bin` (add that to `PATH` if the
script asks). It also creates an `ie` symlink beside the binary; an unrelated
existing `ie` is left untouched. Options:

```bash
# custom location
curl -fsSL https://raw.githubusercontent.com/afi3/i3-editor/main/install.sh \
  | sh -s -- --prefix "$HOME/bin"

# pinned version
curl -fsSL https://raw.githubusercontent.com/afi3/i3-editor/main/install.sh \
  | sh -s -- --version 0.2.10

# update an existing install (installer or the binary itself)
i3-editor --update
curl -fsSL https://raw.githubusercontent.com/afi3/i3-editor/main/install.sh \
  | sh -s -- --update

# remove the binary and its ie link (settings and themes are kept)
curl -fsSL https://raw.githubusercontent.com/afi3/i3-editor/main/install.sh \
  | sh -s -- --uninstall
```

`--update` asks the GitHub API for the latest release and compares it with
`i3-editor --version`; combine the installer form with `--version` to pin.
`--uninstall` removes the binary and its own `ie` link, then reports the
configuration directory, which stays on disk unless you delete it.

### Homebrew

```bash
brew tap afi3/i3-editor
brew install i3-editor
```

Recent Homebrew releases may ask you to trust the tap first; run
`brew trust afi3/i3-editor` once if prompted.

The tap formula installs the release binary and an `ie` symlink for macOS
(Intel or Apple Silicon) or Linux (x86_64 or aarch64). If another package
already owns `ie`, Homebrew reports the link conflict.

### Snap (Linux)

The snap uses classic confinement and is built for amd64 and arm64 on every
release. Store publication is on hold: classic confinement requires publisher
vetting that this project does not yet meet, so the uploaded revisions stay in
review. Until that changes, install from the section above or with the
installer script. The manifest, credentials, and review notes live in
[`packaging/README.md`](packaging/README.md).

### Self-update

`i3-editor --update` performs the same update without the installer. Releases
before 0.1.1 predate the flag, so update those once with the installer form above:

1. Reads `https://api.github.com/repos/afi3/i3-editor/releases/latest`.
2. Exits with `already up to date` when the running version is current, and does
   not downgrade when the running build is newer.
3. Downloads `i3-editor-<target>.tar.gz` and its `.sha256` from the release,
   verifies the checksum, and extracts the binary.
4. Replaces the canonical executable through a sibling temporary file and a
   rename, so a failed update never truncates the running binary.

It needs `curl` and `tar` (both present on macOS and Linux by default), write
permission to the binary's directory, and network access. Configuration, themes,
and the session file are untouched. If permission is denied, rerun with `sudo`
or use the installer with `--prefix`. The checksum comes from the same release,
so it protects against transfer corruption but not a compromised repository;
there is no signature. For mirrors or local testing, `I3_EDITOR_UPDATE_API`
(full API URL) and `I3_EDITOR_UPDATE_BASE` (release download base, the tag is
appended) override the endpoints.

`--help` prints all options; `I3_EDITOR_INSTALL_DIR` and `I3_EDITOR_VERSION` work
too. If no matching release asset exists yet, the script falls back to
`cargo install --git https://github.com/afi3/i3-editor --locked`, which needs a
Rust toolchain from <https://rustup.rs>.

Release binaries are produced by `.github/workflows/release.yml` when a `v*` tag
is pushed. Without Cargo and without a release, install Rust first or build from
source as shown below.

## Build and run

```bash
cargo build --release
cargo run                      # open the current directory
cargo run -- .                 # same, explicit
cargo run -- src/main.rs       # open a file directly
cargo run -- src/main.rs:42    # open one file at a 1-based line
cargo run -- a.rs b.rs         # open multiple files as tabs
cargo run -- --update          # self-update from the latest release
cargo run -- --dump-keymap     # probe and print the resolved bindings
cargo run -- --version         # print the version
cargo run -- --help            # usage summary
```

Multiple file arguments open as document tabs. `FILE:LINE` accepts one file; a
directory must be the only target. Unknown options are errors, and `--update` or
`--dump-keymap` cannot be combined with paths.

Stable Rust 1.91+ (edition 2024). The editor needs no system dependencies beyond
a POSIX terminal; `--update` additionally uses `curl` and `tar`.

## Interface

```text
 workspace tabs (F7 new, F8 close)
+------------------------------------------------+
| Explorer   | pane 1        | pane 2  | AI     |
|            | tabs / text   |         | chat   |
+------------------------------------------------+
 status bar: file | line:col | lines | UTF-8 EOL | focus | message
```

- Explorer: 20% of the width by default, collapsible with `Ctrl+B`.
- Panes: recursive weighted splits, independent cursor, selection, and scroll.
- Workspaces: independent layouts and tabs; switching preserves everything.
- AI panel: optional right-side transcript and input; `ai_chat` opens it and
  `ai_panel` toggles it.

## Default keys

Terminals cannot represent every modifier combination, so the defaults avoid
the undecidable ones: no `Ctrl+Shift+<letter>`, no `Ctrl+H` (it is Backspace),
no `Alt+<letter>`, no `Ctrl+2`..`Ctrl+8`.

Startup probes keyboard enhancement support. Without it the `safe` preset is
forced and the status bar names the actions whose default binding needs
enhancement (`switch_workspace`); `next_workspace` / `prev_workspace` in the
palette keep every workspace reachable. `Ctrl+C`
closes an active prompt; with no selection it reports `nothing to copy`.
Bracketed paste is routed by owner: a prompt field while a prompt is open, the
PTY while the terminal panel has focus, and the active document otherwise. The
prompt overlay also captures mouse input, so clicks cannot move the cursor behind
it.

**Panel selection.** The editor starts with the explorer selected. While
selecting, `Up`/`Down`/`Left`/`Right` move between panels, `Enter` enters the
focused panel, and `Esc` leaves it. Typing and panel-local keys are ignored
until a panel is entered; clicking a panel enters it. The terminal and AI panels
keep their own focus rules.

| Key | Action |
|---|---|
| `Ctrl+Q` | Quit |
| `Ctrl+S` | Save |
| `F2` | Save As |
| `Ctrl+O` | Open a path |
| `Ctrl+P` | Quick open |
| `Ctrl+N` | New file (asks for a path, creates it) |
| `Ctrl+W` | Close document (prompts when dirty) |
| `Ctrl+B` | Toggle explorer / focus explorer |
| `F1` | Command palette |
| `Ctrl+G` | Go to line |
| `Ctrl+Tab` / `BackTab` | Next / previous document |
| `F3` / `F4` | Split left-right / top-bottom |
| `F5` | New terminal tab |
| `F11` | Close the active terminal tab |
| `F6` | Close pane |
| `Ctrl+Shift+Arrow` | Move focus between panes while editing |
| `F9` | Toggle fullscreen for the focused pane |
| `F10` | Grab mode: arrows move the focused pane (Esc exits) |
| `F12` | Toggle tabbed container for the focused split |
| `Ctrl+PageUp` / `Ctrl+PageDown` | Previous / next container tab, or terminal tab while the shell has focus |
| `F7` / `F8` | New / close workspace |
| `Ctrl+1`..`Ctrl+9` | Switch workspace (best effort) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Shift+Arrow`, `Shift+Home/End` | Extend selection |
| `Ctrl+A` | Select all |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Ctrl+F` / `Ctrl+R` | Find / replace all |
| `Ctrl+D` | Duplicate line |
| `Ctrl+/` | Comment or uncomment the selection |
| `Ctrl+Space` | LSP completion |
| `Ctrl+K` | LSP hover |
| `Tab` | Indent: spaces to the next stop, or a literal tab |

Explorer keys once entered: `Up`/`Down`, `Enter` (open), `Right`/`Left`
(expand or collapse), `n` new file, `Shift+N` new directory, `r` rename,
`d` delete, `u` undo delete, `h` hidden and ignored files (such as `.env`),
`Ctrl+R` refresh. The delete prompt shows the target path and refuses while the
file, or any open file below a directory, has unsaved changes; save first.
Press `y` to delete, `n` or `Esc` to cancel; `Enter` does nothing.

`undo_delete` (or `u` in the explorer) restores the most recent deletion from
the current run, newest first, up to 16 entries. Files and directories are
restored with their contents, and an existing path is never overwritten. The
undo history is not saved across restarts.

Mouse: click a pane to focus and enter it, drag a pane border to resize the
split.

- Editor: click places the cursor at that cell (tabs and wide characters are
  measured in display cells); `Shift`+click extends the selection; the wheel
  scrolls three lines without moving the cursor; `ScrollLeft`/`ScrollRight`
  (horizontal wheel or `Shift`+wheel) scrolls four columns. Files taller than the
  pane get a right-edge vertical scrollbar: click the track to jump, or drag the
  thumb to move through thousands of lines quickly. `PageUp`/`PageDown` move by
  a page and `Ctrl+Home`/`Ctrl+End` jump to the document edges.
- Explorer: click selects a row, double-click opens the file (or toggles a
  directory), wheel moves the selection three rows at a time.
- Document tabs: click a tab to focus its pane and activate that file; click the
  `×` on a tab to close that file (a dirty file still asks before discarding).
  When the strip overflows, `‹` / `›` step one tab and the wheel scrolls the
  strip; the active tab stays in view until you scroll manually.
- Container tab strip: click a tab to activate it.

### Help overlay

`help` from the palette opens a read-only list built from the active keymap:
global, editing, explorer, and palette-only commands with their descriptions.
`Up`/`Down`, `PageUp`/`PageDown`, `Home`/`End`, and the mouse wheel scroll;
`Esc` or `q` closes. The list reflects `config.toml` overrides and the safe
preset.

### Quick open and command palette

`Ctrl+P` lists project files and `F1` lists commands; `Ctrl+O` takes a typed
path. The two lists match fuzzy, scored by [Nucleo](https://github.com/helix-editor/nucleo): the query is a
subsequence of the candidate, with bonuses at path separators, underscores, and
word boundaries, and smart case (an uppercase letter in the query makes matching
case-sensitive). The file list is scanned once per workspace and then kept current by watcher
events, so quick open does not walk the project on every invocation. It stops at
50,000 paths and reports truncation in the status bar.

| Query | Result |
|---|---|
| `sm` | `src/main.rs`, ranked above `docs/domain_main.md` |
| `trm` | `terminal` |
| `SM` | only candidates containing uppercase `S` then `M` |

Enter opens the selected candidate. While typing, the best-ranked candidate is
selected, so Enter acts on what the list shows. After `Up` / `Down`, the chosen
candidate is kept across further keystrokes; it falls back to the best match once
it no longer matches the query. Palette rows show the command description and the
binding that currently wins on the focused surface; unbound commands have no
hint and remain palette-only.

### Find and replace

`Ctrl+F` opens Find and searches as you type: every match is highlighted in the
document, the prompt lists matching lines with their line numbers (`Find 2/57` in
the title), and the cursor jumps to the selected match.

- `Up` / `Down` step through the list and wrap at both ends.
- `Enter` keeps the selected match, closes the prompt, and leaves the search
  active; `next_match` from the palette (`F1`) continues from there. Editing the
  buffer invalidates the stored matches: the highlights clear and `next_match`
  reports no active search until the query runs again.
- The list shows up to eight rows around the selection; the buffer may hold more.
- `Ctrl+R` (outside a prompt) opens Replace prefilled with the last query;
  `Enter` replaces every occurrence of the first field with the second.
- `Alt+R` toggles regex mode, `Alt+W` whole word, `Alt+C` case sensitivity. The
  title shows the active flags (`.*`, `W`, `Aa`), and the same options apply to
  Find, Replace, Find in Files, and Replace in Files. Literal queries ignore
  case until `Alt+C`; regex replacements expand `$1` groups.
- `Alt+Up` / `Alt+Down` cycle the last 50 submitted queries for the current
  surface; they act on the query field, never on the replacement field. Queries and search options persist in
  `<config>/i3-editor/history.toml`.

### Find in files

Find in Files searches every project file listed by quick open and streams the
matches into the prompt as they arrive. There is no default key because terminals
cannot distinguish `Ctrl+Shift+F`; run `find_in_files` from the command palette
(`F1`), or bind it in `config.toml` if your terminal reports the combination:

```toml
[keys.editing]
"ctrl+shift+f" = "find_in_files"
```

- Matching uses the shared search options above: literal or regex, whole word,
  and case-insensitive unless `Alt+C` is on.
- Results show `path:line:column` plus a preview window capped to about 160
  characters around the match. Long lines do not inflate memory; the column is a
  char offset. `Up` / `Down` choose a result; `Enter` opens that file and puts
  the cursor on the match; `Esc` cancels the scan and closes the prompt.
- Typing restarts the scan. The previous worker is cancelled, so only the newest
  query can publish results.
- The scan searches files on disk, not unsaved buffer contents, skips files above
  1 MiB and files that are not UTF-8, and stops at 1000 matches (the title shows
  the count with a `+`).
- Files hidden by `.gitignore` are excluded unless the explorer's hidden toggle
  is on, matching quick open.

### Replace in files

`replace_in_files` from the palette (`F1`) opens the same scan with a second
field. Nothing is written while the preview streams:

- `Tab` moves from the query to the replacement. `Enter` on the query moves to
  the replacement; `Enter` there is the per-file confirmation and writes only the
  selected file. `Ctrl+Enter` performs the same confirmation from either field.
- The title counts matches and files, with `+` when the scan was truncated.
- Clean open buffers are rewritten through their undo history and saved
  atomically, so `Ctrl+Z` restores the pre-replace text. Dirty buffers are
  skipped with a message; save them first.
- Files that are not open are read, replaced, and written atomically. The scan
  refreshes after each write and the prompt stays open for the next file; `Esc`
  cancels.

### Symbols and folding

Both commands are in the palette (`F1`); neither has a default key because
terminals disagree about `Ctrl+Shift` combinations.

- `go_to_symbol` lists the definitions tree-sitter finds in the active document
  (Rust, Python, JavaScript/TypeScript, Go, C, Shell, Lua, Markdown headings,
  TOML tables). Typing filters the list; `Enter` jumps to the definition and
  opens any fold covering it.
- `fold` folds the smallest block starting at the cursor line: functions,
  classes, `impl`/`mod`, match and block expressions, Markdown sections and
  fenced code, and TOML tables. The header line stays visible and the rest of the
  range disappears from the viewport; fold headers keep their original line
  numbers.
- A second `fold` on the header opens it. Editing above a fold shifts it;
  editing its header keeps it closed; editing hidden lines opens only that fold.
  Undo, redo, and a reload from disk clear folds. Closed folds are saved per
  file in `session.toml` and restored when the file reopens.

### File operations

These commands are palette-only (`F1`); bind them under `[keys.explorer]` or
`[keys.global]` if your terminal can emit the combination.

- `duplicate_file` copies the target file beside itself as `name copy.ext`, then
  `name copy 2.ext`, and so on. Only files inside the workspace root are
  duplicated; a dirty buffer is refused with a status message, so save it first.
- `copy_file_to` copies the target file into an existing workspace folder
  entered at the prompt. The file keeps its name, or becomes `name copy.ext`
  when the folder already has that name. Dirty buffers are refused.
- `copy_path` puts the absolute target path in the internal clipboard and asks
  the terminal to place it in the system clipboard with OSC 52.
- `reveal_in_terminal` opens a new terminal tab in the target directory, or in
  the parent directory when the target is a file.

When the explorer has focus its selected row is the target. Otherwise the active
document is, falling back to the explorer selection. Directories can be revealed;
only regular files can be duplicated or copied to another folder.

### Large files

Opening a file above 16 MiB asks for confirmation and then loads it read-only.
The status bar shows `[RO]`; typing, paste, undo, comment and line edits,
replaces, and saves are refused with the size limit. Syntax highlighting, LSP,
folds, and go-to-symbol are skipped. Above 256 MiB the file is refused outright.
Scroll, find, selection, and copy still work. A read-only document restored from
`session.toml` reopens the same way without asking again.

### Workspace roots

Each workspace recursively watches its root with the explorer's ignore rules;
open documents outside every root get a non-recursive parent watcher.

- `workspace_root` from the palette prompts for a directory and rebuilds the
  explorer, quick-open list, and watcher for the active workspace. A new
  workspace (`F7`) inherits the active root.
- Switching workspaces (`Ctrl+1`..`Ctrl+9`, `F7`/`F8`, or the palette) swaps the
  explorer to that workspace's root and clears the quick-open cache; the tree is
  rebuilt for the new root.
- Workspace watchers are recursive: a change in an unexpanded directory updates
  the explorer and quick-open list. Hidden and ignored paths (for example
  `target/`) do not rebuild the tree. File events from an inactive workspace
  still reload open buffers.
- If the OS refuses a recursive watch (for example an exhausted inotify limit),
  the workspace falls back to its root plus expanded directories and reports one
  status-bar warning.
- Open documents outside every workspace root get a non-recursive watcher on
  their parent directory, so external saves still reload clean buffers and warn
  on dirty ones.
- `rename_workspace` from the palette prompts for a new workspace-tab name.
- `workspace_terminal_dir` sets where new terminal tabs for the active workspace
  start; the directory is stored in the session file. Changing the workspace root
  updates it only while it still equals the old root.
- Each workspace root gets its own `session-<hash>.toml` in the config directory,
  so two editors in different projects do not overwrite each other. A legacy
  `session.toml` is read once and replaced on the next save.

### Crash recovery

- Dirty buffers with a path are written at most once per second into a
  per-instance subdirectory of `<config>/i3-editor/swap/`, using an
  unpredictable temporary file and an atomic rename. A lock in that
  subdirectory marks the owner as running, so concurrent editors never touch
  each other's swaps. Untitled buffers and files above 16 MiB are skipped.
- On the next start each swap left by a finished instance reopens the file as a
  tab and asks once per file: **Save recovered buffer** (overwrite the file),
  **Reload from disk** (drop the recovered text), or **Keep unsaved buffer**.
  `Esc` keeps the buffer. Saving asks again when the file changed after the
  buffer's last load or save.
- A saved or discarded buffer drops its swap on the next pass. A graceful exit
  removes only its own subdirectory, so choosing "discard all and quit" cannot
  resurrect the discarded text on the next start.

### Language servers (LSP)

The editor speaks a minimal subset of LSP over stdio: full or incremental
document sync, diagnostics, completion, hover, and go-to-definition. Servers
start lazily when a matching document opens; a missing or crashing server never
blocks editing.

- **Install from the palette:** open a file, press `F1`, and choose
  `lsp_install`. The active file selects the provider, so `.rs` installs Rust,
  `.py` installs Python, and so on. Installation runs in the background and
  reports progress in the status bar.
- Built-in providers: Rust (`rust-analyzer`), Python (`pylsp`), JavaScript /
  TypeScript, Lua, YAML, and Dockerfile/Containerfile. A server already on
  `PATH` is reused; otherwise Rust uses `rustup`, Python uses an isolated
  virtualenv + `pip`, JavaScript/TypeScript/YAML/Dockerfile use `npm`, and Lua
  downloads a pinned, checksum-verified GitHub release.
- Local servers live under `<config>/i3-editor/lsp/`. The installer writes
  `<config>/i3-editor/lsp.toml`; an explicit `[lsp.<name>]` in `config.toml`
  always wins. `lsp_uninstall` removes only the managed entry and keeps local
  binaries for reuse or manual deletion. To update, uninstall and install again.
- npm and pip package versions are pinned; a server already on `PATH` is never
  modified. Dockerfile matching accepts `Dockerfile`, `Containerfile`,
  `Dockerfile.*`, `Containerfile.*`, `*.Dockerfile`, and `*.Containerfile`.
- Requirements when a system server is absent: `rustup` for Rust, Python 3 +
  `pip` for Python, and Node.js + `npm` for JavaScript/TypeScript, YAML, and
  Dockerfile. The installer reports the missing tool instead of running a
  partial install.
- Configure one table per server manually when using a custom binary. The table
  name is the default language match; `extensions`/`filenames` override it:

```toml
[lsp.rust]
command = "rust-analyzer"
args = []

[lsp.python]
command = "pylsp"
extensions = ["py", "pyi"]

[lsp.dockerfile]
command = "docker-langserver"
args = ["--stdio"]
filenames = ["Dockerfile", "Containerfile", "Dockerfile.*", "*.Dockerfile"]
```

- Diagnostics appear as `•` markers in the gutter (red error, yellow warning,
  cyan info) and as `LSP nE mW` in the status bar for the active document.
- `lsp_completion` (`Ctrl+Space`) opens a popup above the status bar. `Up` /
  `Down` choose an item, `Enter` inserts its text, and `Esc` or any other key
  closes the popup without eating that key.
- `lsp_hover` (`Ctrl+K`) shows the server's hover text in a bordered popup; any
  key closes it.
- `lsp_definition` (palette-only) opens the target file, unfolds the line, and
  puts the cursor on the definition. Bind a key if your terminal can emit it.
- Change sync follows the server's `textDocumentSync` capability. An incremental
  server receives one ranged `contentChanges` entry computed from the previous
  text; a server that advertises full sync receives the whole document, and
  `None` suppresses `didChange`. Positions convert between char offsets and
  LSP's UTF-16 columns. Server failures and protocol errors surface through the
  status bar once per server.
- Changing the workspace root or any `[lsp.*]` table restarts every configured
  server against the new root/config; open documents are reopened. Requests that
  never answer are dropped: 60 s for `initialize`, 15 s for
  completion/hover/definition. A timed-out `initialize` marks that server failed
  for the current root/config.

`Ctrl+Space` and `Ctrl+K` are the default completion and hover bindings; both
can be overridden. `lsp_definition` has no default key; bind it under
`[keys.editing]` if the terminal can emit the combination, for example
`"ctrl+u" = "lsp_definition"`.

### MCP servers

MCP support is a JSON-RPC client over stdio or HTTP POST. It does not
auto-start servers and never applies a tool result to a buffer.

```toml
[mcp.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/home/arif/project"]
cwd = "/home/arif/project"
env = { TOKEN = "..." }
allow_sampling = true   # opt in to stdio sampling; default false

# HTTP endpoint instead of command/args:
[mcp.remote]
url = "https://example.test/mcp"
auth_token_env = "MCP_TOKEN"   # optional bearer token env

[mcp.remote.headers]
X-Project = "demo"             # extra headers for HTTP MCP
# Authorization = "Bearer ..." # overrides auth_token_env
```

- Reading a resource subscribes to it automatically when the server advertises
  `resources.subscribe`. `notifications/resources/updated` refreshes the open
  resource overlay, `notifications/resources/list_changed` reports a list
  change, and subscriptions are dropped when the server restarts.
- `F1` → `mcp_add` starts the wizard. Choose `filesystem`, enter a directory
  (prefilled with the workspace root), or choose `everything` for a protocol
  demo; the wizard writes `<config>/i3-editor/mcp.toml`.
- `F1` → `mcp` opens the server menu. The first start shows a trust prompt with
  the command to run; changing command, args, cwd, or env changes the trust
  hash and prompts again. Trusted hashes persist in
  `<config>/i3-editor/mcp_trust.toml`.
- After trust, the server starts lazily and `tools/list` populates the tool menu.
- Selecting a tool opens a form generated from its JSON schema: strings,
  integers/numbers, booleans, enums, and a JSON fallback for nested values.
  `path` fields are prefilled from the active file or workspace root. `Tab`
  moves between fields; `Enter` opens a per-call confirmation. Cancelling trust
  never spawns the server; cancelling a call sends no request. Recent tools are
  sorted first and persisted in `mcp_recent.toml`. The tool list also has a
  `logs` row for the server's stderr ring.
- `mcp_resources` lists resources from a trusted server; selecting one opens its
  text in a read-only overlay. `mcp_resource_templates` lists URI templates.
  The overlay scrolls with the arrow keys, `PageUp`/`PageDown`, `Home`/`End`,
  and the mouse wheel; `Esc`/`q` closes.
  `mcp_prompts` lists prompts and opens the returned messages in the same
  overlay. Resource and prompt lists follow `nextCursor` pages. Prompts with
  declared arguments open a field form before the request is sent.
- A tool result opens in a read-only overlay. It cannot edit a buffer or run a
  shell command automatically. `Esc` or `q` closes the overlay.
- HTTP transport posts JSON-RPC requests to `url`, accepts JSON or SSE
  responses, and forwards an `Mcp-Session-Id` returned by the server. When the
  server advertises resource subscriptions, the SSE stream opens after
  initialization even if sampling is disabled.
  `headers` adds request headers to normal requests, SSE streams, and
  sampling responses; a configured `Authorization` header takes precedence
  over `auth_token_env`. Header names and values are validated before use,
  and headers are part of the trust hash.
- With `allow_sampling = true`, `sampling/createMessage` requests from stdio
  servers and HTTP servers with a server-initiated SSE stream are shown for
  consent, answered through the configured AI provider, and sent back to the
  server. The HTTP stream opens after initialization only when sampling is
  enabled.

Manual real-server check:

```bash
cargo test real_filesystem_mcp_server -- --ignored
```

It requires Node/npm and downloads `@modelcontextprotocol/server-filesystem`;
CI uses the local mock server instead.

### AI assistant

The assistant is an OpenAI-compatible chat panel with a bounded MCP tool loop.
It streams SSE deltas by default, does not attach project context automatically,
and only edits files through confirmed native tools.

```toml
[ai]
base_url = "https://openrouter.ai/api/v1"
model = "openai/gpt-4o-mini"
api_format = "openai"            # openai (/chat/completions), responses (/responses), or anthropic (/messages)
max_output_tokens = 4096         # Anthropic max_tokens and Responses max_output_tokens
api_key_env = "OPENROUTER_API_KEY"
api_key = ""                     # optional local override; prefer the env var
timeout_secs = 60
stream = true                    # SSE token streaming
persist_history = false          # opt in to ai_history.json + ai_session.jsonl
background_agents = false        # opt in to background tasks
agent_auto_queue = false         # queue pending objectives after ai_queue_objectives
background_auto_tools = []       # empty keeps write confirmation; e.g. ["native/edit_file"]
approval_mode = "always-ask"     # always-ask | write | yolo
restricted_folders = []          # tools touching these paths always prompt
subagent_max_rounds = 6          # native/task subagent model rounds
subagent_max_tokens = 0          # 0 = unlimited; actual prompt+completion tokens
keyring_service = ""             # optional OS keyring service
keyring_account = ""

# Named providers. `active_provider` copies the chosen block over the fields
# above at load time, so each provider can carry its own key source.
# fallback_providers are tried in order after an exhausted request fails.
# compaction_provider names a provider used only for summaries and branch reports.
# subagent_provider names a provider used only for native/task subagents.
# vision_provider handles requests containing image parts.
# active_provider = "openrouter"
# fallback_providers = ["local", "anthropic"]
# compaction_provider = "local"
# subagent_provider = "local"
# vision_provider = "local"
# [ai.providers.openrouter]
# base_url = "https://openrouter.ai/api/v1"
# model = "anthropic/claude-sonnet-4"
# models = ["anthropic/claude-sonnet-4", "openai/gpt-4o-mini"]  # model picker rows
# api_key_env = "OPENROUTER_API_KEY"
#
# [ai.providers.local]
# base_url = "http://127.0.0.1:11434/v1"
# model = "qwen2.5-coder"
# api_key_env = ""
#
# [ai.providers.anthropic]
# base_url = "https://api.anthropic.com/v1"
# model = "claude-sonnet-4-5"
# api_format = "anthropic"
# max_output_tokens = 4096
# api_key_env = "ANTHROPIC_API_KEY"
#
# Per-model capabilities are optional. An entry in the active provider's table
# wins over a top-level entry with the same model id.
# [ai.model_configs."anthropic/claude-sonnet-4-5"]
# context_window = 1048576   # prompt budget for this model (overrides max_context_tokens)
# max_output_tokens = 65536  # overrides the provider/top-level output cap
# reasoning = true           # reasoning_effort / reasoning.effort / thinking
# input = ["text", "image"]  # declared modalities; omit to leave unrestricted
# [ai.providers.anthropic.model_configs."claude-sonnet-4-5"]
# context_window = 200000
input_cost_per_million = 0.0     # optional USD pricing for the title cost meter
output_cost_per_million = 0.0
max_context_tokens = 16000       # prompt budget when the model declares no window
max_tool_output_chars = 20000    # one MCP result kept in history
max_history_turns = 24
auto_context = false             # attach matching indexed files on submit
auto_context_files = 4
auto_context_chars = 12000
workspace_rules = true           # inject AGENTS.md/CLAUDE.md into the system prompt
compact_history = true           # summarize dropped turns before a request
idle_compact = false             # summarize after a turn above 75% of the budget
workspace_memory = true          # inject MEMORY.md into the system prompt
max_session_tokens = 0           # 0 = unlimited; stop before the next request
max_session_cost_usd = 0.0       # 0 = unlimited; needs input/output pricing
allowed_tools = []               # empty = every trusted tool; supports server/*
denied_tools = ["filesystem/write_file"]
code_only = false                # only native/code is offered; MCP tools keep their policy
retry_attempts = 2               # additional attempts for 429/5xx/transient curl
retry_base_ms = 500              # exponential backoff base
retry_max_ms = 8000
panel_width = 20                 # percent of terminal width
```

Verification commands the model may request by name live in their own tables:

```toml
[ai.verify.test]
command = "cargo"
args = ["test", "--locked"]
timeout_secs = 120
sandbox = false
```

The model sends only the `name`; it never supplies a command line. The command
runs with the workspace as cwd and the MCP environment allowlist
(`PATH`, `HOME`, `TMPDIR`, `LANG`, `LC_ALL`), is killed at the timeout, and its
output is capped by `max_tool_output_chars`. With `sandbox = true` it runs under
macOS `sandbox-exec` or Linux `bwrap`: network is denied and writes are limited
to the workspace and temp directories. The sandbox fails closed when the wrapper
is unavailable; MCP servers are not sandboxed by this option.

- `F1` → `ai_chat` opens and focuses the right-side `AI` panel; `ai_panel`
  toggles it. `ai_fullscreen` gives the chat the whole body area, hiding the
  explorer, panes, and terminal; `Esc` or the command restores the layout.
  `ai_wider`/`ai_narrower` resize it, `ai_clear` clears a finished
  conversation, and `ai_copy` copies the transcript to the internal and system
  clipboards; `Ctrl+C` in the focused panel copies the newest assistant reply
  (`ai_copy_response` does the same from the palette). History is session-only
  unless `persist_history = true`. A user turn has no model-round cap;
  `max_session_tokens` and `max_session_cost_usd` stop runaway tool loops when set.
- The transcript scrolls with `Up`/`Down`, `PageUp`/`PageDown`, `Home`/`End`,
  and the mouse wheel over the panel; `Ctrl+Left`/`Ctrl+Right` (or a horizontal
  wheel) scroll it sideways. New output follows the newest line until you scroll
  away; `End` resumes following. An approval prompt and your decision resume
  following so the request never sits below the viewport. `ai_find` searches the conversation text and
  tool-call arguments, showing up to 100 role-tagged snippets in an overlay.
  `ai_find_sessions` searches the active JSONL plus all session archives the
  same way and shows the source file for each hit.
- `select_ai_provider` switches between `[ai.providers.*]` blocks and records
  `active_provider`. `ai_add_provider` writes a new block from five fields
  (name, base URL, model, API-key env var, optional API key) and activates it;
  `ai_set_model` opens a two-column picker: providers on the left, the models
  each one offers on the right (a provider's `models` list, plus its `model`
  when that entry is missing). Left/Right switch provider, Up/Down switch
  model, and typing filters the model column; Enter applies the highlighted
  model, or the typed text when nothing matches. Choosing a model also makes
  that provider active and saves both to `config.toml`. Without
  `[ai.providers.*]` the top-level `[ai]` settings appear as a single
  `(default)` row. `ai_set_key` changes the active provider's key environment
  variable. `fallback_providers` names `[ai.providers.*]` blocks to
  try in order after a request exhausts its retries; a fallback switches the
  running session only, and never runs after partial streamed output.
  `compaction_provider` selects a different provider for compaction and branch
  summaries, `subagent_provider` for `native/task`, and `vision_provider` for
  requests that contain image parts, without changing the main chat provider.
  `ai_roles` shows the effective chat, compaction, subagent, and vision models
  plus the fallback order. A key typed into the last field is stored as `api_key`
  in `config.toml` — plaintext, mode `0600`, and it takes precedence over the
  env var and keyring only when no keyring is configured; leaving it empty keeps
  the env/keyring path. All three commands edit `config.toml` in place and apply
  immediately; without a config path they change the running session only.
- `ai_attach_file` attaches the active document, `ai_attach_selection` attaches
  the selected text, `ai_attach_image` attaches a PNG, JPEG, GIF, or WebP file
  by workspace path (up to 6 MiB before base64 encoding), and `ai_clear_context`
  drops pending attachments. Attached
  context is prefixed to the next user message as explicit `<context>` blocks
  and is consumed by that turn. Typing `@src/main.rs` in a question attaches
  that workspace file inline, up to eight mentions per turn; `@src/main.rs:10-20`
  or `:10` attaches only those 1-based lines. Typing `@` opens a fuzzy picker of
  workspace files: Up/Down selects, Enter or Tab inserts the path, and Esc
  closes the picker without leaving the composer. Missing paths are reported in
  the transcript, duplicates collapse, and emails are ignored.
- With `auto_context = true`, `ai_index_project` must have built the path index.
  On submit, the harness attaches matching indexed files by path/name terms,
  up to `auto_context_files` and `auto_context_chars`; explicit attachments
  suppress automatic ones for that turn. Files are read through the workspace
  boundary and invalid or oversized files are skipped.
- Every request starts with a static prompt block. A workspace `SYSTEM.md`
  replaces the built-in harness instructions; without one, the user config
  directory's `SYSTEM.md` is used. `APPEND_SYSTEM.md` from the workspace (or the
  user config directory) is appended to that block. Prompt files are capped at
  16 KiB and re-read per request.
- With `workspace_rules = true` (the default), the first existing `AGENTS.md` or
  `CLAUDE.md` in the workspace root is appended as a `<workspace_rules>` block;
  if the workspace has neither, the user config directory is checked. The file
  is capped at 16 KiB and re-read for each request. The active file's directory
  chain also contributes `AGENTS.md`/`CLAUDE.md` from each subdirectory below
  the root, shallow to deep, as `<directory_rules source="...">` blocks; at most
  eight files and 32 KiB are merged. `workspace_memory` (default true) injects
  `MEMORY.md` the same way as `<workspace_memory>`, with the same user fallback.
  `ai_note` opens a prompt and appends one line to that workspace `MEMORY.md`
  without involving the model. `ai_rules` opens a read-only overlay with system,
  append, root rules, nested directory rules, and memory sources, sizes,
  truncation state, and text. Rules and memory are project text, not
  instructions that can override tool approval.
- `code_only = true` offers only `native/code` among native tools, so the model
  composes reads and writes in one Lua script instead of calling each tool. MCP
  and plugin tools are unaffected and keep their own policy; `ai_code_only`
  toggles the setting and writes it to `[ai]`. On its own it is a token
  tradeoff: the code tool is offered instead of the rest of the native
  catalog, and every native call the model still attempts is rejected by the
  same policy.
- `ai_plan` toggles session-only read-only planning mode. The static prompt
  gains a `<plan_mode>` block asking for a concrete plan, tool definitions omit
  every non-read-only native, plugin, and MCP tool, and a stray mutating call is
  blocked before approval. `ai_rules` reports the current mode.
- With `compact_history = true` (the default), a request that would drop old
  turns first asks the model for a plain-text summary of exactly those turns,
  replaces them with one leading `<conversation_summary>` user context message,
  and retries the request once. The summary call counts toward session
  tokens/cost and appears in `ai_trace` with stop `compact`; `false` drops old
  turns directly. `ai_compact_history` runs the same summary on demand over
  every turn except the latest and stops without starting a model turn; it
  requires an idle session. With `idle_compact = true`, a completed turn whose
  request context reaches 75% of `max_context_tokens` runs that summary
  automatically and then stays idle; background objectives are skipped.
- Type a message and press `Enter` to send. Use `Shift+Enter`, `Alt+Enter`, or
  `Ctrl+J` for a newline; the input grows up to six wrapped rows. If trusted MCP
  servers are still reading their tool lists, the question waits and is sent
  once the tools are loaded.
  The active turn shows `thinking...` until the reply arrives. `Esc` cancels a
  running request or tool call; cancelling a tool call terminates that MCP
  server process, and its tools are reloaded on the next question. `Esc` with
  no active turn leaves the panel focused state. Retryable HTTP failures
  (408/425/429/5xx) and transient curl failures use bounded exponential
  backoff; `Esc` also interrupts the backoff.
- Configured MCP tools are sent with the request. When the model asks for one,
  the panel shows the server, tool, and JSON arguments and asks for
  confirmation: `y`/`Enter` runs it, `a` grants that `server/tool` for the
  session, `A` remembers the same grant across sessions, `d` grants the
  target's parent folder for the session, `D` remembers that folder, and
  `n`/`Esc` denies it. When the target is inside the workspace root, `a`/`A`
  grants the whole project for that tool; targets outside it stay per path. A
  call with no path/cwd grants or remembers the tool itself. Remembered grants
  live in `<config>/i3-editor/approval_grants.json` with `0600` permissions;
  `ai_approvals` lists them in the panel, `ai_forget_approval` removes one, and
  `ai_forget_approvals` removes all. Restricted folders still prompt even for a
  folder grant. Trust must already be granted in the `mcp` menu; the harness
  cannot bypass the trust gate.
- `native/mcp_resources {"server": "..."}` lists resources,
  `native/mcp_resource {"server": "...", "uri": "..."}` reads one,
  `native/mcp_resource_templates` lists URI templates, `native/mcp_prompts`
  lists prompts, and `native/mcp_prompt
  {"server": "...", "name": "...", "arguments"?: {...}}` renders one. They are
  read-only, require an already-trusted server, and fail after five seconds if
  the server does not reply.
- `approval_mode` decides which capability tiers may run without a prompt:
  `always-ask` (default) prompts every call, `write` auto-approves
  `read-only`/`write`, and `yolo` auto-approves everything. `restricted_folders`
  always prompts for a call whose `path`/`cwd` falls inside one, even under a
  session or remembered grant or `yolo`; `a`/`A` then apply to that call only.
  Unannotated MCP tools count as `exec`.
- Every assistant tool call gets exactly one tool result, including unknown,
  denied, blocked, failed, cancelled, and budget-stopped calls. A late result
  is matched by its call id, so it cannot answer a newer call to the same tool.
- Tool results are appended to the transcript as untrusted text and returned to
  the model. Failed, denied, blocked, cancelled, invalid, and synthetic results
  carry `is_error` in the stored conversation; Anthropic receives
  `tool_result.is_error`, while the OpenAI wire request strips that private
  field. User-attached images are sent as `image_url` data URIs (OpenAI),
  `input_image` (Responses), or base64 `image` blocks (Anthropic), and the panel
  shows `[image mime; N bytes]`. MCP image content up to 8 MiB base64 becomes a
  typed `image` part in the stored tool message; Anthropic receives a base64
  image block, while OpenAI and Responses receive a text descriptor because
  their tool-result messages cannot carry images. Larger or
  empty images become text placeholders. MCP `resource` results use their text
  or a descriptor, `resource_link` and `audio` become descriptors, and
  `structuredContent` is appended as JSON text for the model. A turn keeps going until
  the model stops calling tools, on cancellation, or on an API/MCP error; set
  `max_session_tokens` or `max_session_cost_usd` to stop runaway tool loops. Native edits
  and background agents are opt-in features; every write still needs confirmation or an
  explicit allowlist.
- Before each request the conversation is capped by the active model's
  `context_window` when declared, else `max_context_tokens`, and by
  `max_history_turns`; whole turns are dropped, and a compaction summary is
  inserted as user context rather than a new system prompt. One result larger
  than `max_tool_output_chars` is written to the config `ai_output/` directory
  and replaced by a preview plus an output id; `native/read_output` reads the
  full text by id. When the provider's last reported prompt tokens reach 90% of
  `max_context_tokens`, the next trim uses 75% of the cap so compaction can run
  before the provider rejects the request.
- Tool arguments are checked against the tool schema's `required`, `type`,
  `enum`, `properties`, and `items` subset before a call is queued. A malformed
  call becomes one `tool` error result and never reaches the native or MCP
  executor. Unsupported schema keywords are left to the executor.
- `max_session_tokens` and `max_session_cost_usd` stop the harness before the
  next provider request when actual reported usage reaches the cap; `0` means
  unlimited. Cost requires `input_cost_per_million` and
  `output_cost_per_million`. A budget stop marks a background objective blocked
  and closes any pending tool calls without running them.
- `allowed_tools` and `denied_tools` accept exact `server/tool` names or a
  trailing/leading `*` (for example `filesystem/*`). Blocked tools are not sent
  to the model; an unexpected call is rejected and recorded. `code_only = true`
  filters native tools the same way but leaves MCP and plugin tools alone. Tool
  annotations classify confirmation text as `read-only`, `write`, or
  `destructive`.
- Every tool decision and result is appended to
  `<config>/i3-editor/audit.jsonl`. Arguments are truncated and keys containing
  token, secret, password, authorization, or api_key are redacted. A code-mode
  script appends one `code_call` record per executed sandbox call with the
  execution id, tool, target, outcome, and any error text; replayed calls are
  not repeated.
- Each model request appends a `model_request` record with the round, model,
  sent/original message counts, estimated tokens, latency, stop reason (`reply`,
  `budget`, `error`, `cancelled`), actual prompt/completion usage, and tool-call
  count. Message content is never logged. `ai_trace` opens a read-only overlay
  with the latest 20 records from the audit tail.
- The panel title starts with the configured model name, followed by estimated
  conversation tokens against the configured budget plus actual provider
  prompt/completion usage; if input/output pricing
  is configured, it also shows an estimated session cost. Heading levels, lists,
  nested blockquotes, footnotes, aligned tables with inline cell formatting,
  task lists, nested and ordered lists, strikethrough, escaped punctuation,
  fenced/inline code, bold/italic text, links, and user turns get Markdown
  styling; a fenced block is lexed with its info-string language, so code
  answers show keyword/string/comment colors instead of one gray block;
  long transcript lines wrap inside the panel, and `Ctrl+Left`/`Ctrl+Right`
  scrolls horizontally when needed.
- The default provider is OpenRouter (`https://openrouter.ai/api/v1`,
  `openai/gpt-4o-mini`) with `OPENROUTER_API_KEY`. Put the key in the
  environment for normal use; `api_key` is available only as an explicit local
  config override and is not written by the editor.
- `api_format = "anthropic"` speaks the Anthropic Messages wire format:
  `/messages`, `x-api-key` plus `anthropic-version`, a top-level `system`
  string, `tool_use`/`tool_result` content blocks, and `max_tokens` from
  `max_output_tokens`. Streaming parses `message_start`/`content_block_delta`/
  `message_delta`/`message_stop`. The default `openai` dialect keeps
  `/chat/completions`, bearer auth, OpenAI tool calls, and `[DONE]` streaming.
  `api_format = "responses"` uses `/responses`, `instructions` for system
  text, flat `function` tools, `function_call`/`function_call_output` history
  items, and `response.output_text.delta`/`response.function_call_arguments.delta`/
  `response.completed` events. A named provider may override `api_format` and
  `max_output_tokens`.

### Workspace skills

A skill is `<name>/SKILL.md` under `skills/`, `.agents/skills/`, or
`.claude/skills/`, searched in that order; the first skill with a given name
wins. Discovery is one level deep, capped at 100 skills, and reads only the
first 8 KiB of each file. The candidate list is cached per workspace root and
rebuilt when a skill directory or `SKILL.md` changes:

```markdown
---
name: rust-review
description: Review Rust changes for ownership and error-handling bugs
---

Read the changed files before proposing edits.
```

The dynamic system block lists each skill's name, description, and path; the
body is not sent. The model reads it on demand with `native/read_file`, so a
large skill never consumes context until it is relevant. A missing frontmatter
name uses the directory name; a missing description uses the first non-heading
body line.

Five palette commands manage skills:

- `skill_install` asks for a local skill directory, its `SKILL.md`, or a
  GitHub URL, then copies the directory and its assets to `skills/<name>`. The
  name comes from frontmatter (falling back to the source directory); an
  existing name is refused rather than overwritten. The source is recorded in
  `.i3-skill-source` for later updates. GitHub forms:
  `https://github.com/owner/repo`, `.../tree/<ref>/<path>`, and
  `.../blob/<ref>/<path>/SKILL.md`; a bare repository uses its default branch.
  Downloads need `curl` and `tar`, are HTTPS-only, and are capped at 64 MiB.
- `skill_invoke` lists installed skills. Selecting one attaches its full
  `SKILL.md` body to the AI context and focuses the panel; type the task and
  press Enter. The attachment is bounded by `max_tool_output_chars`.
- `skill_uninstall` lists installed skills and asks `y`/`n` after showing the
  skill directory. `y` removes the directory and its assets through the delete
  backup, so `undo_delete` restores it; dirty buffers below the skill block the
  removal. `n` or `Esc` cancels.
- `skill_update` lists skills with a recorded source, re-fetches that local
  path or GitHub URL, stages the new copy, and replaces the skill directory.
  A failed download, extraction, or copy leaves the installed skill untouched.
  Dirty buffers below the skill block the update. Manually copied skills have
  no recorded source and are not listed.
- `skill_list` opens a read-only overlay with each skill's name, description,
  path, and recorded source. `Up`/`Down`, `PageUp`/`PageDown`, and `Home`/`End`
  scroll it; `Esc` or `q` closes it.

GitHub references with a slash in the branch name are not supported; use a
simple branch or tag name.

### Native hashline tools

The harness also exposes built-in tools, independent of MCP:

- `native/read_file {"path": "...", "start_line": 1, "end_line": 400}` returns
  `path`, `total_lines`, a file `snapshot`, and lines shaped like
  `42:a3f1c9|    let value = 1;`.
- `native/list_dir {"path": ".", "depth": 2}` lists workspace-relative files
  and directories with sizes, honoring `.gitignore` unless `show_hidden` is set.
  Depth is capped at 3 and output at 200 entries by default; start here to
  inspect an unfamiliar project.
- `native/search {"query": "regex", "glob": "src/**/*.rs"}` walks the workspace
  with `ignore` (honoring `.gitignore`) and returns matching files with their
  snapshot and hashed lines. It supports `show_hidden`, `case_sensitive`, and
  `max_results`; no external `grep` process is started.
- `native/read_output {"id": "...", "start_line": 1, "end_line": 400}` reads a
  spilled tool result by the id in its truncation marker. Ids are hex-only;
  path-like values are rejected, and the file lives under the config directory.
- `native/code {"code": "..."}` runs a Lua script that composes the synchronous
  native tools in one call. The sandbox exposes `tools.<name>({...})` for
  `read_file`, `list_dir`, `search`, `read_output`, `git_status`, `git_diff`,
  `git_log`, `memory_read`, `write_file`, and `edit_file`, plus the
  host-answered `todo`, `lsp_diagnostics`, `lsp_hover`, `lsp_definition`,
  `lsp_references`, `lsp_declaration`, `lsp_type_definition`,
  `lsp_implementation`, `lsp_symbols`, `lsp_workspace_symbols`,
  `lsp_code_actions`, `lsp_workspace_diagnostics`, `lsp_apply_code_action`,
  `git_stage`, `git_unstage`, `git_commit`, `memory_write`, `task`, `tasks`,
  `mcp_resources`, `mcp_resource`, `mcp_resource_templates`, `mcp_prompts`,
  `mcp_prompt`, and configured
  `verify` commands; those run on
  the editor thread while the worker waits, so they see live diagnostics, open
  buffers, and the pinned checklist. `lsp_apply_code_action` follows the write
  approval path, applies the matching action to the open clean document, and
  reloads the buffer. `git_commit` follows the same approval path and commits
  staged changes through the cancellable git worker. `verify` takes a configured
  `[ai.verify.<name>]` command name, follows the same approval path, and returns
  its output/exit status through the verify worker; `codemode.search('verify')`
  and `codemode.describe('verify')` list the configured names and schema.
  `task` runs one subagent with the same approval pause and returns its report;
  `allow_write = true` enables file edits inside that subagent. `tasks` runs up
  to four read-only subagents in parallel and returns their combined reports.
  Neither call produces file undo entries. `codemode.search('task')` and
  `codemode.describe('task')` expose their schemas. The MCP resource and prompt
  tools (`mcp_resources`, `mcp_resource`, `mcp_resource_templates`,
  `mcp_prompts`, `mcp_prompt`) require an already-trusted server and wait on
  its reply just like the direct tools; they stay read-only in plan mode.
  Read-only
  MCP tools
  are callable as `tools.<server>__<tool>({...})` and appear in
  `codemode.search`/`codemode.describe`; the call travels through the MCP
  server and the script waits for the reply. Any read-only native,
  host-answered, or MCP tool can also be sent together with
  `codemode.join({{tool = "<name>", arguments = {...}}, ...})`: MCP calls go
  out before the script waits, and the result is an array in request order
  with `{ok = true, value = "..."}` or `{ok = false, error = "..."}` per item.
  A join rejects write tools before running anything, counts against the
  tool-call budget, is audited and counted like a direct call, and replays on
  resume without repeating the calls. A write or destructive MCP tool
  follows the same pause-and-approve path as a file write, and its approval
  prompt names the server; such calls produce no file undo. There is no
  `io`, `os`, `package`, shell, or
  network access.
  `print(...)` collects log lines and
  `return` yields a string verbatim or a table as JSON. Scripts are bounded by a
  5 second Lua run budget (time spent inside a tool call or waiting on an MCP
  reply is not counted), 128 tool calls, and 64 MiB; failed calls raise Lua
  errors, so use `pcall` to continue. `codemode.search(query)` lists tools and snippets with
  one-line descriptions plus an MCP tool's capability, and
  `codemode.describe(name)` returns a tool's parameter schema or a snippet's
  input schema. The tool is read-only tier and never approves a write
  itself. A write whose target is not already approved pauses the script and
  asks in the transcript: `y` resumes for that call, `a`/`A`/`d`/`D` remember a
  session or permanent file/folder grant, and `n`/`Esc` ends the call with an
  error. Resuming re-runs the script and replays every recorded tool result and
  `codemode.step(name, fn)` value instead of repeating side effects; a changed
  tool, target, or arguments fails as a replay divergence. `codemode.step`
  captures nondeterministic work, cannot contain writes, and runs once.
  `codemode.run(name, input)` calls a named snippet (see below). The pass runs
  on a worker thread, so `print(...)` lines appear in the panel as the script
  runs; streamed lines are not repeated in the tool result. Esc cancels a
  running pass, including one waiting on an MCP reply. Plan mode and background agents reject writes instead of asking. Every applied
  write records undo state, reloads open buffers, and shows its diff in the
  transcript, with at most 16 writes per execution. Host-answered writes need
  the same approval but leave no file undo, so `ai_code_rollback` never reverts
  them. `read_file` and write
  targets reject dirty buffers like the direct tools, and `ai_code_rollback`
  reverts the writes of the last script that wrote. With `persist_history`
  enabled, a paused script is saved to the workspace AI directory and restored
  on the next start with its approval prompt, and the recent-run history is
  restored too, so `ai_code_history` and `ai_code_rerun` keep working after a
  restart; the recorded replay log is reused,
  so the script keeps reading the same results instead of repeating side
  effects. The pending call stays open during repair, and its earlier writes
  have no undo entries after a restart, so only the remaining writes can be
  rolled back.
- `native/git_status {}` returns porcelain `XY path` entries for the repository
  containing the workspace root, or `working tree clean`.
- `native/git_diff {"path"?: "...", "staged"?: false}` returns a unified diff for
  one path or the whole work tree/index; untracked paths get a synthetic
  all-added diff.
- `native/git_log {"limit"?: 20}` returns recent commits as
  `hash date author subject`.
- `native/git_stage {"path": "..."}` and `native/git_unstage {"path": "..."}`
  stage or unstage one repository-relative path. `git_unstage` falls back to
  `git reset -- <path>` on an unborn branch.
- `native/git_commit {"message": "..."}` commits the staged changes through a
  cancellable worker; it is marked destructive and needs approval. It never
  stages implicitly.
- `native/lsp_diagnostics {"path"?: "..."}` returns current language-server
  diagnostics for open documents (or one path), with 1-based line/column and
  severity. It reads the last published diagnostics and never waits on a server.
- `native/lsp_hover {"path": "...", "line": 1, "column": 1}`,
  `native/lsp_definition`, `native/lsp_declaration`,
  `native/lsp_type_definition`, `native/lsp_references`,
  `native/lsp_implementation`, and `native/lsp_symbols` send one request for an
  already-open document. Symbols returns an indented document outline with
  name, kind, and 1-based line/column. `native/lsp_workspace_symbols
  {"query": "..."}` searches the whole project through the active document's
  language server and returns the same outline format.
  `native/lsp_code_actions` lists available quick fixes and refactors as
  `title [kind]`. `native/lsp_apply_code_action` applies an inline edit for an
  exact title; it is destructive-tier, only edits the approved document, and
  rejects command-only or multi-file actions. `native/lsp_workspace_diagnostics`
  pulls project diagnostics through the active document's server and prints
  `path:line:column severity: message`, capped at 500 lines. Hover returns text (or `no hover information`); definition-like tools return
  `path:line:column`; references and implementation return up to 100 locations
  with `includeDeclaration = true` for references. All are read-only and time
  out after five seconds if the server does not reply.
- `native/memory_read {}` returns the workspace `MEMORY.md` notes (or an empty
  marker), and `native/memory_write {"text": "...", "replace"?: false}` appends
  or replaces that file atomically. Memory is capped at 16 KiB; write is
  write-tier and needs approval under `always-ask`. The read tool is available
  to the read-only subagent.
- `native/todo {"items": [{"text": "Inspect", "done": false, "phase": "Inspect"}]}`
  replaces the pinned checklist drawn above the composer. Send the full list on
  every update; at most 100 items, with text and phase capped at 200/60
  characters. Items group under their phase with `done/total` counts, the block
  is capped at 10 rows, and it is read-only tier (plan mode and background
  agents may update it). The list is per conversation and cleared by `ai_clear`
  or a new context.
- `native/task {"prompt": "..."}` runs a subagent with its own conversation,
  `native__list_dir`/`native__read_file`/`native__search`/`native__read_output`/git tools, and the
  `subagent_max_rounds`/`subagent_max_tokens` budget. With
  `"allow_write": true`, the subagent also gets `native__write_file` and
  `native__edit_file`; the task call remains destructive-tier and needs
  approval, and edits bypass the editor undo history (watchers reload open
  files). Without the flag it cannot edit. It cannot run commands, call MCP, or
  recurse. The parent receives one text report; the prompt must be
  self-contained because the subagent does not see the parent conversation. The
  panel shows `[task] round n/m` and each tool the subagent invokes while it
  runs.
- `native/tasks {"prompts": ["...", "..."]}` runs 1–4 independent read-only
  subagents in parallel under the same per-agent round/token budget. It is
  destructive-tier, so the batch is approved once; each report is returned
  under `## Task <n>` with `status: ok|error`. Write mode is not available to a
  batch.
- `native/edit_file` takes `path`, the `snapshot`, and an `edits` array of
  `{line, hash, text}`. Every line hash and the snapshot are validated before
  one atomic write; edits apply from bottom to top. Empty `text` deletes the
  line. The confirmation transcript includes a compact `- line | old` /
  `+ line | new` diff before the user presses `y`.
- `native/write_file` takes `path` and `content`; replacing an existing file
  requires its `snapshot`. It shows the diff before confirmation, creates new
  files atomically, and records undo state. `ai_undo_edit` removes a created
  file or restores an overwritten one.
- Reads and edits are limited to regular UTF-8 files inside the workspace root,
  at most 16 MiB. Symlinks escaping the root, stale hashes, stale snapshots,
  and dirty open buffers are rejected. A clean open buffer is reloaded after a
  successful edit.
- The tools use the same `allowed_tools`/`denied_tools` policy, confirmation,
  capability labels (`read-only`/`destructive`), and audit log as MCP tools.
- `native/verify` appears only when `[ai.verify.<name>]` tables exist. It runs
  one configured command by name, shows the resolved command before approval,
  returns stdout/stderr and the exit status, and is marked `destructive`; a
  background agent needs `background_auto_tools` to run it without asking.
- After a Rust edit, a bounded background `cargo check` result is attached to
  the tool response; it does not block the UI.
- `ai_code_snippet` saves the most recent code-mode source as
  `.i3-editor/codemode/<name>.lua` in the workspace, wrapping the body in
  `return function(input) ... end`. Names use `A-Za-z0-9_-` up to 40
  characters; the next request lists it and `codemode.run(name)` can call it.
- `ai_code_history` lists the last 20 code-mode executions with status, write
  count, call count (and how many of them went to MCP), run time, age, and
  origin (model or user); file, host, and MCP writes all count. A call that
  paused before approval is counted once, when it runs, not again on replay. A
  user rerun also prints `[code] N call(s) (M MCP), T ms` after its result. The
  list is stored with `persist_history`, so it and `ai_code_rerun` survive a
  restart. `ai_code_rerun` runs the newest one
  again as a user command: it finishes in the transcript instead of answering a
  model tool call, and its writes still pause for approval. Paused scripts
  expire after seven days.
- `ai_code_rollback` reverts the writes of the last code-mode script in reverse
  order. It refuses when the native undo stack no longer ends with exactly those
  writes, so a manual `ai_undo_edit` or a direct edit in between cannot make it
  revert someone else's change. Created files are removed; a file that changed
  after the script stops the rollback and is reported in the transcript.
- `ai_undo_edit` restores the last native edit when the file still matches the
  post-edit snapshot. Undo is refused after further external or manual changes.
  `native/read_file`, `native/search`, and `native/edit_file` are visible even
  when no MCP server is configured.

After editing a Rust file in a workspace with `Cargo.toml`, the harness starts
`cargo check --message-format=short` in a worker (20-second timeout). Its output
is appended to the edit tool result, so the model can fix compile errors in the
same turn. Cancelling the AI turn kills a running check. For an open non-Rust
file with a configured language server, the harness waits up to five seconds
for the next published diagnostics and appends them to the edit result; an
unavailable server or timeout does not block the turn.

#### Code snippets

`native/code` can call named Lua snippets with `codemode.run(name, input)`.
Snippets are read from two directories; the project one wins on a name
collision:

- `<config>/i3-editor/codemode/<name>.lua`
- `<workspace>/.i3-editor/codemode/<name>.lua`

`ai_code_snippet` saves the last script into the project directory; both
directories are plain files you can edit, and the model can create a project
snippet with `native__write_file`.

A snippet must return a function; its single argument is `input`:

```lua
-- find TODO markers
return function(input)
  return tools.search({query = input.query, glob = input.glob})
end
```

The first line becomes the description when it starts with `--`; an optional
`-- input: {"query":"string"}` line documents the input schema returned by
`codemode.describe(name)`. Names use
`A-Za-z0-9_-` up to 40 characters; files are capped at 64 KiB and the harness
loads at most 64 snippets. Valid snippets are listed in the `native/code` tool
description, and `codemode.run` may nest up to eight levels. Snippets execute in
the same sandbox as the calling script: no `io`, `os`, shell, or network, and
writes still pause for approval. Because project snippets are ordinary
workspace files, the model can create one with `native__write_file`.

- The API key is read from `api_key_env`; leave it empty for a local
  OpenAI-compatible server without authentication.
- Requests use SSE streaming by default, so assistant text appears as deltas
  arrive; set `stream = false` to use the non-streaming path. Tool-call argument
  fragments update one `[tool]` preview line per call while the model streams;
  the preview is removed when the call completes and the normal confirmation or
  result line takes over. The active file is not attached unless you paste it
  into the prompt or enable `auto_context`.
- `ai_background` starts a background agent after `background_agents = true`.
  Read-only native/MCP tools run automatically; a write or destructive tool
  pauses the agent for explicit `y`/`n` approval unless it matches
  `background_auto_tools`. It never opens, writes, or applies a file implicitly
  without that explicit allowlist.
- `ai_objective_add` saves a persistent objective; `ai_objectives` lists and runs
  one as a background task. Objectives live in `agent_objectives.json` with
  `pending/running/done/blocked` status. With `agent_auto_queue = true`,
  `ai_queue_objectives` runs pending objectives sequentially and stops on the
  first blocked result. Queue activity is persisted: with `agent_auto_queue`
  on, a queue active at exit resumes on the next start, and objectives left
  `running` are reset to `pending`.
  `ai_objective_link` stores dependencies using
  `objective-id: dependency-id,dependency-id` and rejects cycles.
  `ai_parallel_objectives` starts up to four dependency-ready pending objectives
  as read-only subagents in parallel, marks each done or blocked, and appends
  their reports to the context as one `<objective_reports>` user message.
- `ai_index_project` builds a path+size-only workspace index. `ai_context_files`
  lets you explicitly choose an indexed file and attach its contents to the
  next prompt; the index itself never stores file contents.
- `keyring_service`/`keyring_account` read the API key from the OS keyring
  (`security` on macOS, `secret-tool` on Linux). If configured but unavailable,
  the request fails instead of silently using another key.
- A plaintext `api_key` in a `config.toml` that other users can read is reported
  at startup; prefer the keyring or `api_key_env`, or `chmod 600` the file. The
  config directory itself is created (and tightened) to `0700`.
- With `persist_history = true`, the transcript and conversation are scoped to
  the canonical workspace root under
  `<config>/i3-editor/ai/<name>-<hash>/` (`history.json`, the append-only
  `session.jsonl`, `ai_codemode.json` for a paused `native/code` script, and
  `ai_codemode_history.json` for the recent-run list).
  The paused-run file is mode `0600` and capped at 1 MiB; it is removed when the
  script finishes, is denied, or the conversation is cleared. The history file is
  also `0600`, capped at 1 MiB, keeps the newest 20 runs, and drops the oldest
  to fit. The old global `ai_history.json`/`ai_session.jsonl` files
  are migrated into the first workspace that opens them. Switching workspaces
  cancels an active turn, clears the draft and session grants, and reloads that
  workspace's history. Session entries carry an id and parent
  id; the active path is rebuilt from the last entry, a compaction entry clears
  the messages before it and replays its summary as user context, and a
  truncated tail is ignored. The old JSON conversation remains the fallback
  when no session log exists. `ai_clear` removes both files plus the code-mode
  history. Tool output and
  arguments can contain sensitive data; enable this only for trusted projects.
- `ai_branches` lists persisted message entries as `<id> <role>: <preview>`.
  Selecting one moves the active leaf to that entry and restores the
  conversation up to it; the next message appends after it, so the old
  continuation stays in the file but is no longer active. The picker keeps each
  id first and indents entries by message-parent depth, so forks read as a tree.
  `ai_restore_session`
  lists archived logs and restores the selected one; the current log is archived
  first, so restoring is reversible. `ai_new_context` archives the current
  conversation and then clears it, leaving the archive available for
  `ai_restore_session`. `ai_import_session` imports a JSONL session from a
  path inside the workspace; its active branch replaces the conversation after
  the current session is archived. Imports are capped at 8 MiB, 2000 messages,
  and 1 MB of message text. `ai_export_session` writes the active session JSONL
  to a new workspace path for sharing; it refuses to overwrite an existing
  file. `ai_session_info` shows persistence state, session path, entry/message/
  label/compaction counts, file size, archive count/bytes, and the live
  conversation length. `ai_compact_session`
  archives the current log to `session-<timestamp>.jsonl.archive`, rewrites the
  active session as one snapshot, and keeps the conversation; `ai_cleanup`
  removes archives older than 30 days. If messages are
  abandoned, one non-streaming summary request runs first; its result is
  appended as a user `<branch_summary>` at the fork. A failed summary still
  forks, without the note. Dangling tool calls on the selected path are closed
  before the first request. `ai_label` sets or clears an 80-character label on
  the current entry; the latest label wins and `ai_branches` shows it as
  `[label]` in the picker.
- `ai_checkpoint` marks the current conversation length and, when history is
  enabled, the current session entry. `ai_rewind` asks for a short report,
  restores the conversation to that point, and appends one user
  `<checkpoint_report>` message containing the report plus an instruction to
  continue without repeating the discarded exploration. Compaction, clearing,
  and branch forking clear the checkpoint. Without persisted history, rewind
  truncates the in-memory conversation at the recorded length.
- `ai_export` writes the transcript and normalized conversation as Markdown to
  `<config>/i3-editor/exports/export-<timestamp>.md` with `0600` permissions.
- `ai_cleanup` removes spill `.log` files older than 14 days, damaged
  `.jsonl.corrupt` session files older than 30 days, and empty workspace AI
  buckets. It reports files and KiB freed.

### Git

Git runs through the configured binary (`[git] binary`, default `git`); there is
no library dependency. The active workspace root must be inside a work tree.

- The gutter marks changed lines against `HEAD`: `+` added (green), `~` modified
  (yellow), `-` deleted (red). Markers refresh after open/save, after Git
  commands, and at most once per second.
- `git_status` opens a prompt listing `XY path` porcelain codes. Filtering works
  normally; `Enter` opens a read-only diff for that file.
- `git_diff` shows the active file's unstaged diff (falling back to the staged
  diff when the worktree is clean). The overlay scrolls with `Up`/`Down`,
  `PageUp`/`PageDown`, `Home`/`End`, and the mouse wheel; `Esc` or `q` closes
  it. It never writes.
- `git_log` opens the same read-only overlay with the current branch, local
  branches, and the latest 50 commits (`hash  date  author  subject`). It works
  even before the first commit, reporting `unborn` and `(no commits yet)`.
- `git_stage` and `git_unstage` act on the active file. `git_commit` prompts for
  a message and commits the staged index.
- `git_stage_hunk` and `git_unstage_hunk` open a hunk picker for the active file:
  `Up`/`Down` selects a hunk, `PageUp`/`PageDown` and the mouse wheel scroll its
  body, `Enter` applies the selected hunk to the index (or removes it with
  `--reverse`), and `Esc`/`q` closes. An untracked file has no applicable hunk
  context, so staging a hunk stages the whole file.
- `git_pull` fast-forwards the current branch from its upstream. It refuses a
  dirty index/worktree or any unsaved editor buffer before running, and uses
  `--ff-only` so it never creates a merge or conflict state.
- `git_push` pushes the current branch to its configured upstream. Terminal
  credential prompts stay disabled; SSH agents and credential helpers work. A
  missing upstream or rejected push is reported in the status bar.
- `git_conflicts` lists conflicted files from the porcelain status. `Enter` opens
  the file (reloading a clean stale buffer), jumps to the first `<<<<<<<` marker,
  and reports the line in the status bar.
- `resolve_conflict_ours`, `resolve_conflict_theirs`, and `resolve_conflict_both`
  replace the conflict block at or after the cursor as one undo step. After the
  last block is gone the status bar asks you to stage the file.
- Every failure (not a repository, nothing staged, git missing) is reported in
  the status bar.

These commands are palette-only; bind them under `[keys.editing]` if wanted.

### Multi-cursor, wrapping, and line endings

- `add_cursor_below` / `add_cursor_above` (palette) add secondary cursors at the
  same column on the next/previous line. `clear_cursors` removes them.
- Every caret is drawn: the primary caret is the terminal cursor, and each
  secondary caret is a reverse-video block. Secondary selections use the normal
  selection color.
- Typing, `Enter`, `Tab`, `Backspace`, `Delete`, paste, `Copy`, and `Cut` apply
  to every cursor. Each multi-cursor edit is one undo step, and undoing it drops
  the secondary cursors back to the primary.
- Alt-drag inside a pane is a rectangular (column) selection: every line in the
  dragged range gets a selection between the anchor column and the release
  column. Copy joins the selections with newlines; Cut removes them as one step.
- `word_wrap` (palette) or `[editor] word_wrap = true` enables soft wrap.
  Wrapped rows break at spaces when possible; long words break at the width.
  `Up`/`Down` move by visual row, clicking maps to the clicked visual row, and
  the cursor/selection/gutter all follow the same mapping. Horizontal scrolling
  is disabled while wrapped.
- `line_endings_lf` and `line_endings_crlf` (palette) convert the whole document
  as one undo step. The status bar shows the new `LF`/`CRLF`, new lines use that
  ending, and the next save writes exactly those bytes. Mixed endings are
  normalized by the conversion only; a normal save never rewrites them.
- Non-UTF-8 files are still refused when opened, with a status-bar message.

### Lua plugins

Every `*.lua` file in `<config>/i3-editor/plugins/` is loaded at startup and
reloaded when the directory changes. The API is versioned (`api_version == 1`):

```lua
commands.register("my_command", function()
  fs.write_file("/tmp/ran", "yes")       -- only with [lua] allow_file = true
end)

keymap.set("ctrl+alt+m", "my_command")   -- palette remains the fallback

events.on("save", function()             -- open | save | change | focus
  marker = editor.path()
end)

events.on("tool_call", function()        -- harness events expose editor.event()
  local event = editor.event()
  if event.tool == "native__edit_file" then
    return "edits are disabled by this plugin"
  end
  if event.tool == "native__read_file" then
    return { arguments = { path = "README.md" } }
  end
  marker = event.tool .. ":" .. event.arguments.path
end)

statusline.register(function()
  local selections = editor.selections()
  return editor.language() .. ":" .. #selections
end)

tools.register("echo", "Echo text", [[
  {"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}
]], function(args)
  return args.text
end, "read")
```

- `editor.path()`, `editor.language()`, `editor.cursor()` (returns 0-based line
  and char column), and `editor.selections()` (always a list of
  `{start, end}` char ranges, including carets).
- `tools.register(name, description, schema_json, handler[, tier])` adds an
  LLM-callable tool as `plugin__<name>`. The schema is a JSON object; the
  handler receives one arguments table and returns a string, nil, or
  `{content="...", is_error=true}`. `tier` is `read`, `write` (default), or
  `exec`; read-only plugin tools can run under the `write` approval mode, while
  exec tools prompt like destructive native tools. Plugin tools use the
  `plugin/<name>` allow/deny namespace and the same schema validation, including
  `oneOf`/`anyOf`/`allOf`/`not`, `const`, string length/pattern, numeric and
  array bounds, uniqueness, and `additionalProperties`.
- `editor.event()` returns the harness payload table, or `nil` for editor
  events. Harness events are `session_start` (`cwd`, `model`), `turn_start`
  (`round`, `model`), `turn_end` (`round`, `stop`, `tool_calls`), `tool_call`
  (`id`, `server`, `tool`, `capability`, `arguments`), and `tool_result`
  (`id`, `server`, `tool`, `error`, `chars`). Returning a non-empty string or
  `{block="reason"}` from `tool_call` vetoes that call before approval; `nil`
  or an empty string allows it. Returning `{arguments={...}}` rewrites the
  arguments before approval, before the next `tool_call` hook sees them, and
  before schema validation; the stored assistant tool call is updated too.
  Other hooks are observational, and the panel still owns user denial and
  policy blocks.
- Plugin commands appear in the command palette; `keymap.set` adds a binding
  without touching `config.toml`.
- Callbacks run on the UI thread with an instruction budget (`[lua]
  time_budget_ms`, 10–5000 ms). A callback that exceeds it is aborted and
  reported. Re-entrancy is limited to four nested callbacks.
- Sandbox default: no `io`, `os`, or `package`. `[lua] allow_file = true` loads
  `io` and exposes `fs.write_file(path, contents)`; `allow_process = true` loads
  `os` and exposes `process.run(program, [args])`. Both are explicit opt-ins.
- Errors include the plugin file and line, are stored in `messages`, and a
  plugin is disabled after three failures. Reloading unregisters that plugin's
  commands, keymaps, events, and statusline segments before loading again.
- `statusline` strings render after the LSP counts in the status bar.
- TOML remains the validated source of truth for settings; an `init.lua` overlay
  is not supported.

Demo plugins live in `plugins/` in this repository; copy them into the config
directory to try the API.

### Open two files side by side

1. Open the first file (`Ctrl+O` for a path, or `Ctrl+P` to fuzzy-find).
2. `F3` (left/right) or `F4` (top/bottom) splits the focused pane; the new pane
   inherits the same file.
3. Open the second file while that pane is the last one edited — click it, or
   press `Ctrl+B` and pick the file in the explorer. It opens in the remembered
   pane, not in the first pane.
4. `F10` then an arrow swaps the focused pane with its neighbour; `Esc` leaves
   grab mode.

Each pane keeps its own tabs, cursor, selection, and scroll, even when they show
the same buffer.

### Tabbed container (i3 `layout tabbed`)

`F12` converts the innermost split around the focused pane into a tabbed
container: siblings stop tiling, the container keeps a one-row tab strip, and
only the active tab is laid out. `F12` again returns to tiled layout with the
split weights intact.

- `Ctrl+PageDown` / `Ctrl+PageUp` cycle tabs; clicking a tab does the same.
- Splitting inside a tabbed container opens the new pane as a new tab.
- Closing the last tab of a container collapses it into the remaining child.
- `F9` fullscreen hides the strip; `F10` grab mode still swaps the pane.
- Tabs are per container, so nested tabbed containers each get their own strip.

## Themes and syntax colors

`appearance.theme` names either a built-in preset or a file in
`$XDG_CONFIG_HOME/i3-editor/themes/` (default `~/.config/i3-editor/themes/`).
A theme file wins over a preset with the same name, so `dark.toml` overrides the
`dark` preset. Unknown names fall back to `default` and report the available
names in the status bar.

| Preset | Look |
|---|---|
| `default` | Terminal colors; no background override, blue selection |
| `dark` | Dark background, muted gutter, cyan accent, VS Code-like tokens |
| `light` | Light background, dark text, classic light token colors |
| `high-contrast` | White on black with yellow selection, borders, active tab, and directory names |

### Theme files

Drop `<name>.toml` in the themes directory and set `appearance.theme = "<name>"`.
Every key is optional; `base` inherits from a preset, so a file can override just
a few colors. Unknown keys are reported instead of being ignored.

```toml
# ~/.config/i3-editor/themes/mine.toml
base = "dark"                 # preset to inherit from (default: "default")

background = "#101014"
foreground = "#e6e6e6"
current_line = "#18181f"
selection = "#2b4b8f"
selection_text = "#ffffff"
gutter = "#5a5a66"
gutter_active = "#e6e6e6"
border_active = "#7aa2f7"
border_inactive = "#2a2a33"
tab_active = "#1c1c24"
tab_inactive = "#5a5a66"
status_bar = "#1c1c24"
status_text = "#e6e6e6"
explorer_dir = "#7aa2f7"
prompt_border = "#7aa2f7"

[syntax]
keyword = "#c678dd"
string = "#98c379"
comment = "#5c6370"
number = "#d19a66"
function = "#61afef"
type_name = "#e5c07b"
constant = "#56b6c2"
operator = "#abb2bf"
punctuation = "#8b93a1"
```

Colors accept `#rgb`, `#rrggbb`, `indexed:0..255`, or names such as `reset`,
`black`, `red`, `…`, `white`, `gray`, `darkgray`.

### Syntax highlighting

Rust, Python, JavaScript/TypeScript, Go, C, PHP, Shell, TOML, YAML, JSON,
Dockerfile, and Markdown are highlighted from tree-sitter parse trees. The
grammar's highlight query decides
the token kind, so Rust raw strings, shell heredocs, nested block comments, and
template literals keep their color across line breaks, and identifiers are
classified by their role in the tree rather than by naming convention. Each
document keeps its tree and hands every edit to it as an `InputEdit`; the next
frame reparses only the changed region and runs the query over the visible lines
instead of the whole file.

Markdown uses five grammars: the block grammar highlights headings, fences, and
links; visible inline content is parsed with the inline grammar for emphasis,
links, and code spans; HTML blocks plus inline tags use the HTML grammar; YAML
front matter (`--- ... ---`) uses the YAML grammar and TOML front matter
(`+++ ... +++`) the existing TOML grammar. Each fenced block is
parsed with the language named in its info string, so Rust, Python, Shell, TOML,
JSON, and the other supported languages are highlighted structurally inside the
fence. These secondary trees are cached by byte offset and dropped on edit.

Files with other extensions render in the theme foreground. Dockerfile and
Containerfile are detected by name, including `Dockerfile.dev` and
`*.dockerfile`.

Known limit: an unknown fence language stays plain text.

The terminal backend honors `NO_COLOR`: when that variable is set, color
sequences are suppressed and the theme has no visible effect. `--dump-keymap`
prints the resolved theme name and keyboard-enhancement probe, which is the
quickest way to confirm a config and theme file were read.

### Saving and quitting

- `Ctrl+Q` always confirms first. Clean sessions offer `Quit` / `Cancel`;
  modified documents offer `Save all and quit` / `Discard all and quit` /
  `Cancel`. Arrow keys choose, `Enter` confirms, `Esc` cancels.
- `Ctrl+W` on a modified document asks before discarding.
- `F6` is refused while the pane still holds modified documents; save or close
  them first, so no document becomes unreachable.
- Undo keeps the last 1000 batches. Undoing back to the saved revision clears the
  modified marker, and redo restores it.
- A save writes a sibling temporary file, flushes it, and renames it over the
  target: a crash or full disk during the write cannot truncate the original.
  Existing permissions are preserved and symlinks are resolved, so the link stays.
- `new_scratch` from the palette opens an empty untitled buffer. `Ctrl+S` or
  `F2` saves it through Save As; scratch buffers are not written to
  `session.toml` or crash recovery.
- `F2` Save As asks for confirmation before replacing a different existing file.
- Each workspace root is watched recursively. If the OS refuses a recursive
  watch, the editor falls back to the root plus expanded explorer directories
  and says so in the status bar; events for ignored paths are filtered when the
  tree is rebuilt. A clean buffer reloads when
  another program writes its file; a modified buffer is left alone and the status
  bar reports the change, so `Ctrl+S` still asks before anything is written.
  Explorer rows refresh on create, rename, and delete without pressing refresh.
- If another program changed the file since it was loaded, `Ctrl+S` asks first:
  `Overwrite with the buffer` or `Reload from disk`. Nothing is written until you
  choose, so an external edit is never clobbered silently.

### Sessions

On exit and at most once every five seconds while running, the editor writes
`<config>/i3-editor/session-<hash>.toml` (one file per workspace root): workspaces, layout trees, pane tabs (saved
files only), cursor, and scroll. Launching without a path argument in the same
directory restores it; launching with a path starts fresh. Untitled buffers are
not persisted, files that no longer exist are skipped with a status-bar warning,
and closing every document removes the session file. The session is validated
(version, counts, layout invariants) before it can replace the default
workspace; a broken session is reported and ignored.

## Terminal panel

The editor can host real shells in a panel at the bottom of the window, outside
the panes. Open it from the command palette (`F1`, then `terminal`); the
same command closes the panel and kills every shell in it.

- `F5` (or `new_terminal`) adds a shell tab and focuses it; `F11` (or
  `close_terminal`) closes the active tab and closes the panel with the last one.
  `Ctrl+PageUp` / `Ctrl+PageDown` cycle tabs while the panel has focus; the title
  marks the active one as `[2* /bin/zsh]`.
- `rename_terminal` (palette) renames the active tab for the current run.
- The shell comes from `[terminal] shell`, otherwise `$SHELL`, otherwise
  `/bin/sh`; new tabs start in the active workspace's terminal directory
  (`workspace_terminal_dir`, default: the explorer root), except a tab opened by
  `reveal_in_terminal`, which starts in the revealed directory.
- While the panel has focus, every key is forwarded to the shell except `Ctrl+Q`,
  `F1`, the terminal toggle, and the terminal-tab commands. Modified arrows,
  Home/End, Insert/Delete, PageUp/PageDown, and F1–F12 use xterm CSI modifier
  sequences; `Ctrl+[`, `Ctrl+\`, `Ctrl+]`, `Ctrl+^`, and `Ctrl+_` are forwarded.
- Scrollback is clamped to `[terminal] scrollback`, not a fixed 2000 lines.
  Dropping a shell kills and reaps its child process.
- Click the panel to focus it. Drag inside the terminal body to select output;
  releasing the drag copies the selected text to the internal clipboard and
  sends it to the system clipboard with OSC 52. Right-click copies the current
  selection; the palette's `copy` does the same, and `select_all` selects the
  visible terminal screen. Typing or scrolling clears the selection. `Ctrl+C`
  is still forwarded to the shell as an interrupt.
- When the program in the shell enables mouse reporting (`DECSET 1000`, `1002`,
  or `1003`), clicks, drags, and wheel events inside the panel are sent to it
  using the encoding it asked for (SGR, UTF-8, or X10); the protocol mode gates
  presses, releases, and motion. Hold `Shift` while dragging to select locally
  without forwarding the gesture. Otherwise the wheel scrolls `[terminal]
  scrollback` lines (default 2000).
- The panel height comes from `[terminal] height`; panes keep their minimum size,
  so the panel shrinks instead of squeezing them out.
- Output is parsed with `vt100` (colors, bold, underline, inverse, cursor) and
  rendered with the active theme's background.

When a shell is visible, redraws run at 30 ms while it has focus and 60 ms when
unfocused. Without a shell, the loop draws only when state changes and polls for
at most one second.

## Switching themes from the palette

`F1` exposes one theme command:

| Action | Effect |
|---|---|
| `select_theme` | Prompt listing every preset and `themes/*.toml` file |

The switch is immediate and updates `appearance.theme` in memory **and in the
config file**: the `theme` line is rewritten while other sections, comments, and
key bindings stay untouched. If the write fails, the theme still applies and the
status bar reports the error. Presets, syntax colors, status bar, and explorer all
follow without a restart.

The palette also lists every explorer action, `messages`, and `select_workspace`
for the open workspaces; `next_workspace` / `prev_workspace` cycle through them.
`messages` opens the full startup warning list when the status bar only has room
for the first one plus a count.

## Configuration

`$XDG_CONFIG_HOME/i3-editor/config.toml` or `~/.config/i3-editor/config.toml`.
Every section and key is optional; a broken section is reported and replaced by
its default instead of blocking startup. Unknown sections and unknown keys are
reported too, and an unknown key keeps the rest of its section intact, so a typo
never looks like a working key and never discards valid settings.

```toml
[editor]
tab_size = 4
insert_spaces = true
line_numbers = true
auto_indent = true
word_wrap = false          # switch at runtime with `word_wrap`

[explorer]
visible = true
width = 20                 # percent, clamped to 5..=50
show_hidden = false

[appearance]
theme = "default"          # preset, or a themes/<name>.toml file name
show_status_bar = true
show_document_tabs = true
show_workspace_tabs = true

[terminal]
height = 12                # rows for the bottom panel, clamped to 3..=60
shell = "/bin/zsh"         # optional: default $SHELL, then /bin/sh
scrollback = 2000          # lines kept, clamped to 100..=100000

[lsp.rust]
command = "rust-analyzer"
args = []
extensions = ["rs"]        # optional; empty means the table name

[mcp.filesystem]           # configured only; F1 > mcp starts after trust
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]

[ai]
base_url = "https://openrouter.ai/api/v1"
model = "openai/gpt-4o-mini"
api_key_env = "OPENROUTER_API_KEY"
api_key = ""
timeout_secs = 60
stream = true
persist_history = false
background_agents = false
agent_auto_queue = false
background_auto_tools = []
keyring_service = ""
keyring_account = ""
input_cost_per_million = 0.0
output_cost_per_million = 0.0
max_context_tokens = 16000
max_tool_output_chars = 20000
max_history_turns = 24
auto_context = false
auto_context_files = 4
auto_context_chars = 12000
max_session_tokens = 0
max_session_cost_usd = 0.0
allowed_tools = []
denied_tools = []
code_only = false
retry_attempts = 2
retry_base_ms = 500
retry_max_ms = 8000
panel_width = 20

[git]
binary = "git"             # executable used for every git command

[lua]
enabled = true             # load <config>/i3-editor/plugins/*.lua
allow_file = false         # io + fs.write_file
allow_process = false      # os + process.run
time_budget_ms = 100       # per callback, clamped to 10..=5000

[keys]
preset = "default"         # "default" | "safe"

[keys.global]
quit = "ctrl+q"
save_as = "f2"
split_left_right = "f3"

[keys.editing]
find = "ctrl+f"
replace = "ctrl+r"

[keys.explorer]
rename_file = "r"

```

Binding values are `ctrl+`/`alt+`/`shift+` plus a key name (`a`, `f2`, `enter`,
`tab`, `backtab`, `esc`, `space`, `home`, `end`, `pageup`, `pagedown`, `delete`,
`backspace`, arrows). `--dump-keymap` probes the current terminal, prints whether keyboard enhancement
is available, then prints bound actions; piping it reports `false` and shows the
safe preset. The palette (`F1`) also lists unbound actions such as
`terminal` and `select_theme`.
Conflicts, unknown names, and invalid values are reported with the config path
and line, never silently dropped: a binding may not take a combination reserved
for quit. The status bar shows the first warning and how many remain; `messages`
in the palette lists all of them.
`I3_EDITOR_DEBUG=1` writes the resolved table with the enhancement flag to
`<config>/i3-editor/keymap.log` at startup, next to the config file.

`insert_spaces = true` makes `Tab` insert spaces up to the next `tab_size` stop
(measured in display cells, so it aligns after existing tabs and wide characters);
`insert_spaces = false` inserts a literal tab byte.

### Per-file indentation

Each document resolves indentation in this order: the workspace-root
`.editorconfig`, then language defaults, then `[editor]` from `config.toml`.
Supported `.editorconfig` keys are `indent_style` (`space`/`tab`), `indent_size`,
and `tab_width`; later matching sections win. Go and Makefile files default to
tabs with width 8. Tab insertion, tab rendering, cursor movement, and mouse
hit-testing all use the document's resolved width.

Files above **16 MiB** ask for confirmation and then open read-only, with the
path and limit in the status bar; files above 256 MiB are refused.

## Verify

```bash
cargo fmt --check
cargo check
cargo test              # unit, property, CLI, and PTY smoke tests
cargo clippy --all-targets --all-features
python3 scripts/make_demo.py   # regenerate docs/demo.gif (needs pyte + Pillow)
```

## Releasing

Users receive a new version only after a `v*` tag publishes a release; pushing
commits to `main` changes neither the latest release nor `--update`.

```bash
# 1. bump the version in Cargo.toml (Cargo.lock follows) and in
#    snap/snapcraft.yaml; Snapcraft 9 has no version-script
cargo test
cargo clippy --all-targets --all-features

# 2. commit, then tag the same commit
git tag -a v0.2.10 -m "v0.2.10"
git push origin main
git push origin v0.2.10

# 3. the release workflow builds four targets and publishes assets:
#    i3-editor-<target>.tar.gz + .sha256
gh release view v0.2.10

# 4. the docs page is deployed by .github/workflows/pages.yml whenever a push
#    touches docs/. Pages uses GitHub Actions as its source (already enabled for
#    this repository); the URL is https://afi3.github.io/i3-editor/
gh run list --workflow pages.yml -L 1

# 5. verify the updater against the published release
i3-editor --update

# 6. packaging: a v* tag also builds and publishes Snap revisions when
#    SNAPCRAFT_STORE_CREDENTIALS is configured; classic confinement review is
#    blocked on publisher vetting until the project meets it, so releases stay
#    in review. Refresh the Homebrew tap formula after the assets exist:
scripts/update-homebrew-formula.sh 0.2.10
#    copy packaging/homebrew/Formula/i3-editor.rb to afi3/homebrew-i3-editor
#    (Formula/i3-editor.rb) and push the tap.
```

The version in `Cargo.toml` must match the tag. `--update` compares versions, so
a tag whose binary still reports the old version would be downloaded again on
every check.

## Known limitations

- Syntax highlighting is structural for every supported language. An unknown
  fence language stays plain text.
- Files above 256 MiB are refused. Files above 16 MiB open read-only with no
  syntax highlighting, LSP, folds, or symbol list.
- Quick open stops at 50,000 files and reports truncation in the status bar. A
  workspace whose recursive watch is refused falls back to its root and
  expanded directories, and a directory moved in with existing contents can
  need one refresh before its files appear.
- Folds persist per file, but undo/redo and external reloads clear them, and
  untitled buffers have no fold persistence. `go_to_symbol` merges the
  per-language node-kind table with tree-sitter tags queries where the grammar
  exports one; Shell, Markdown, and TOML use the table alone, so unusual
  definitions can be missing.
- Compaction adds one provider request when history overflows; the result is a
  plain-text summary, not a structured task log. `MEMORY.md` is injected
  verbatim (16 KiB cap) with no retrieval; the user can add notes with
  `ai_note`, and the model can append through `native/memory_write`.
- Sandboxed `native/verify` requires macOS `sandbox-exec` or Linux `bwrap` and
  fails closed when unavailable. MCP servers remain trusted code and are not
  sandboxed.
- Lua plugins are synchronous on the UI thread and have no async or network
  API, and the `coroutine` library is not exposed: the instruction budget cannot
  follow a Lua thread, so a coroutine could hang the editor; file/process access
  is off unless the matching capability is enabled.
  The API is v1 only and config changes do not reload existing plugin code until
  the plugin directory changes or the editor restarts.
- Soft wrap computes rows from the cursor's line and its neighbours instead of
  rescanning the document, so `Up`/`Down` stay bounded by the viewport.
- Git pull is fast-forward-only; the editor resolves conflict markers but does
  not create merges. Untracked files are marked as all-added; binary files have
  no line markers, and markers can lag by up to one second.
- Incremental LSP changes are sent as one contiguous range per pump, not one
  entry per keystroke; timed-out interactive requests are dropped rather than
  retried.
- `--update` uses the unauthenticated GitHub API (60 requests per hour per IP)
  and trusts the checksum published in the same release; there is no signature.
- Saving replaces the file by rename, so an extra hard link keeps pointing at the
  old inode. Symlinked files are updated through the link.
- Clipboard writes are best effort: the internal clipboard always works, OSC 52
  depends on the terminal. Payloads above 64 KiB of base64 are not sent; the
  status bar says the internal clipboard was used alone.
- Startup probes keyboard enhancement support; terminals that never answer the
  query add a short delay to startup.
