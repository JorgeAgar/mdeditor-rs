<img src="assets/icon.svg" width="64" height="64" alt="">

# mdeditor-rs

A native Markdown editor built on [markdown-viewer-zed](https://github.com/JorgeAgar/markdown-viewer-zed)
and GPUI. Existing files open in the original rendered view. Choose **Edit**
to change the Markdown, then **Preview** to see your changes before saving.
Choose **New** for an empty draft.

**Alt-click** (Option-click on macOS) a passage to edit it directly in preview,
or choose **Live Preview** and click where you want to type. The active
block shows its Markdown. Other blocks stay formatted. Click another block
to render the previous one. **Done** or **Esc** returns to reading without
saving. Use **Save** to write the changes.

In Live Preview, Ctrl+A selects the active block. Use **Edit** for selections
spanning multiple blocks. Click placement is approximate where formatting
hides source characters, for example inside a link.

## Usage

Build this prototype locally with Rust and the [platform libraries](docs/contributing.md).

```sh
cargo build --release
./target/release/mdeditor examples/demo.md
```

Switching modes follows the passage at the top of the window. Inside a
wrapped block, the position is approximate because the two views have
different line heights. Toggle back without scrolling to retain the original
cursor and selection. Each tab keeps its own undo history. A dot marks unsaved changes.
Use Ctrl+X, Ctrl+C, Ctrl+V, Ctrl+Z and Ctrl+Shift+Z in the editor, or the
corresponding Command shortcuts on macOS. Shift with the arrows extends a
selection. Long lines scroll horizontally. Editing requires UTF-8.

**Save** checks for conflicting file contents, writes a temporary file and
then replaces the original. **Save As** requires a new filename. If a file
changed elsewhere, use Save As to keep both copies. Close and quit pause
on a dirty tab so you can save, discard or cancel. There is no autosave.

| Key                                  | Action                                    |
| ------------------------------------ | ----------------------------------------- |
| `Ctrl+N` / `Cmd+N` | New draft |
| `Ctrl+E` / `Cmd+E` | Toggle Edit and Preview |
| `Ctrl+Shift+E` / `Cmd+Shift+E` | Toggle Live Preview |
| `Ctrl+S` / `Cmd+S` | Save |
| `Ctrl+Shift+S` / `Cmd+Shift+S` | Save As |
| `Ctrl+O`                             | Open files (native file picker)           |
| `Ctrl+W`                             | Close tab (closes the window if empty)    |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`        | Next / previous tab                       |
| `Ctrl+PgDn` / `Ctrl+PgUp`            | Next / previous tab                       |
| `Ctrl+R` / `F5`                      | Reload                                    |
| `Ctrl+Q`                             | Quit                                      |
| `Ctrl+C` / `Ctrl+A`                  | Copy the selected text / select all       |
| `Esc`                                | Close the context menu, or clear the selection |
| `↑ ↓` `j k` `PgUp PgDn` `Space` `Shift+Space` `Home End` `g G` | Scroll        |
| `Cmd+O` / `Cmd+W` (macOS)          | Open files / close tab                    |
| `Cmd+R` / `Cmd+Q` (macOS)          | Reload / quit                             |
| `Cmd+Shift+]` / `Cmd+Shift+[` (macOS) | Next / previous tab                     |
| `Cmd+C` / `Cmd+A` (macOS)          | Copy the selected text / select all       |
| Middle click on a tab                | Close it                                  |

## Preview

In both Edit and Preview, the mouse wheel glides smoothly and a touchpad
swipe slows to a stop after you lift your fingers. Click to stop scrolling.
Typing or moving the caret also stops the glide. In Preview, you can drag
the scrollbar or click its track to move a page.

Text can be selected with the mouse, across paragraphs, lists, tables and code
blocks: drag over it, double-click a word, triple-click a line, or
Shift+click to extend. `Ctrl+C` copies it as plain text (table cells are
separated by tabs), and a right click opens a menu with Copy and Select All.
On Linux the selection is also the primary selection, so a middle click
pastes it elsewhere. Dragging across a link selects it instead of following
it.

Code blocks are syntax highlighted, and ```` ```mermaid ```` blocks are drawn
as diagrams. Math is supported: inline `$…$` becomes Unicode text (`x²`,
`α ≤ β`), while `$$…$$` and ```` ```math ```` blocks are typeset like KaTeX.

Standalone images load from local files or HTTP(S) URLs in the background,
with alt text shown if loading fails. Animated GIFs play, a linked image (such
as a CI badge) opens its link when clicked, and reloading reads changed local
images again (`Ctrl+R` reads all of them).

You can also drag files onto the window. Clicking a link to a local `.md` file
opens it in a new tab, `#anchor` links scroll to the matching heading (repeated
headings are `#name-1`, `#name-2`…, as on GitHub), and footnote references
jump to their footnote. Clean tabs in Preview reload automatically when they change on
disk.

`-n` / `--new` starts a separate instance. `MDVIEW_FONT` and `MDVIEW_MONO_FONT`
override the fonts. macOS prefers Helvetica Neue when Inter and IBM Plex Sans
are unavailable, preserving bold and italic formatting.

## Why it starts fast

- **Single instance (the same approach as Zed's CLI).** The first `mdeditor`
  listens on `$XDG_RUNTIME_DIR/mdeditor-2.sock` (or in a private
  `$TMPDIR/mdeditor-$UID/` directory when that's unset or not private). Later runs send their paths over
  that socket and exit right away, so they skip GPU, window and font setup.
  The paths open as tabs in the window that's already running.
- **Files are parsed in parallel with startup.** A worker thread reads and
  parses the files (`pulldown-cmark`) while GPUI connects to Wayland/X11, loads
  the fonts and creates the GPU context.
- **Parsing on demand.** Typing updates the source buffer. Returning to
  Preview parses changed text once. Each frame reuses the parsed blocks.
- **Virtualized list.** As in Zed's Markdown preview, only the rows on
  screen get laid out; large tables, lists, code blocks and quotes are split
  across rows so huge documents stay smooth to scroll.
- **Patched GPUI.** GPUI is vendored in `crates/gpui` with three startup
  fixes: it no longer compiles the render pipelines twice, it compiles them in
  parallel, and it initializes Vulkan while the fonts load. Time to the first
  frame dropped from ~105 to ~89 ms on an Intel GPU, and from ~159 to ~103 ms
  on lavapipe. Details are in [crates/gpui/MDVIEW.md](crates/gpui/MDVIEW.md).
- **Heavy rendering never blocks a frame.** Display math and Mermaid
  diagrams are rendered on a background thread the first time they scroll
  into view, then cached. Syntax
  highlighting is a small built-in lexer that runs while parsing, so it loads
  nothing at startup.
- **Small dependency footprint.** The editor reuses GPUI's existing
  `unicode-segmentation` and `tempfile` dependencies for cursor movement and
  saving. The preview uses RaTeX for math and merman for diagrams.
  Remote images reuse GPUI's existing HTTP/TLS dependencies, initialized
  lazily. The release build uses full LTO and is stripped.

## Documentation

The architecture, startup performance, rendering pipeline, the GPUI fork, how
to contribute, and the roadmap are documented, with diagrams, in
[`docs/`](docs/README.md). AI agents: see [`AGENTS.md`](AGENTS.md).

GitHub CI runs formatting, guards, clippy and headless tests. Real window
tests run locally with `scripts/check.sh --e2e`; see [testing](docs/testing.md).

## Layout

```
src/main.rs      startup, single-instance socket, key bindings, font pick
src/cli.rs       argument parsing, help text, socket message format
src/viewer.rs    window: tabs, actions, live reload, drag & drop
src/viewer/      source buffer, native text input, file actions and window tests
src/tabs.rs      the tab list and active tab
src/links.rs     link routing (anchors, other Markdown files, URLs)
src/rows.rs      virtualized list rows (splits large tables, lists, code and quotes)
src/selection.rs text selection: positions in the document, hit-testing, copied text
src/graphics.rs  display math and Mermaid -> images, rendered in the background and cached
src/render.rs    block model -> GPUI elements
src/theme.rs     light/dark palettes (follows the system appearance)
crates/mdview-core/  the GUI-free core (no GPUI dependency, fast tests):
  src/markdown.rs   Markdown -> block model (pulldown-cmark)
  src/highlight.rs  syntax highlighting for code blocks (built-in lexers)
  src/latex.rs      inline math -> Unicode text
crates/gpui/     vendored GPUI 0.2.2 with startup fixes (see MDVIEW.md)
patches/         those fixes as a diff against upstream gpui 0.2.2
tests/           end-to-end tests of the binary, docs checks, guard snapshots
scripts/         check.sh (run before every commit), guards, startup and mutation tests
fuzz/            fuzz targets for the parser
docs/            documentation for contributors (with diagrams)
```

## Not supported yet

- Raw HTML blocks. They're skipped.

Platform integration is isolated under `src/platform/`; Markdown parsing and
rendering stay shared. Windows uses DirectX and a per-user named pipe; Linux
uses Vulkan and a Unix socket. macOS uses Metal, Unix IPC and native
Finder/Dock events. Releases collect verified artifacts before publishing once.

Native CI attempts actual Windows/macOS GPU presentation and records startup
timings and light/dark screenshots; see [validation evidence](docs/testing.md#native-validation-evidence).

On Windows, the initial window fits smaller desktops so its native title bar
and controls remain on screen.
