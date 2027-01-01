<img src="assets/icon.svg" width="64" height="64" alt="">

# mdeditor-rs

A native Markdown editor built on [markdown-viewer-zed](https://github.com/JorgeAgar/markdown-viewer-zed)
and GPUI. Both views are editable. Files and new drafts open in **Preview**.
Click a passage to edit it in place. Move the caret into bold, italic,
strikethrough, inline code or a link to reveal its Markdown. The other
spans stay formatted. Single line breaks stay visible as you move around.
Click another block or press **Esc** to render the previous one. You can
also start typing immediately at the top of a newly opened file.

Use the icon at the right end of the tab bar or **Ctrl+E** (**Cmd+E** on
macOS) to switch views. The `</>` icon opens Source and the magnifying
glass opens Preview. Tabs scroll independently of the icon. Both views
share the same undo history. Use **Ctrl+S** (**Cmd+S** on macOS) to save.

In a saved Markdown file, type `![alt](` in Preview or Source to suggest
folders and files of any type relative to the document. Type to filter, use **↑/↓**
to select and **Tab** or **Enter** to complete. Choosing a folder lists its
contents. Completing a filename preserves its query, fragment and title.
Spaces are inserted as `%20`. **Esc**, scrolling or switching tabs dismisses
suggestions. In Vim, **Esc** also leaves Insert mode. Inline code and code blocks keep their normal Tab and Enter
behavior.

Use **Ctrl+B**, **Ctrl+I** and **Ctrl+K** for bold, italic and links.
Bold and italic keep surrounding whitespace outside the markers and format
multiline selections one nonblank line at a time. Selecting the text inside
an existing multiline span and toggling its style removes the outer markers.
Typing an opening bracket or Markdown delimiter can insert its closing
partner. Backspace between an empty pair removes both characters.

Type `---` on its own line to insert a horizontal divider, even directly
below a paragraph. Preview treats three or more dashes this way. Use
`## Title` for a level-two heading. Other Markdown readers may interpret
the dashes as a heading underline unless you leave a blank line above them.

Press **Enter** to continue a bullet, numbered list, task or quote. Enter
on an empty item ends it. **Shift+Enter** inserts a plain newline outside quotes.
**Tab** and **Shift+Tab** indent and outdent list items, including those in quotes. Click a task
checkbox to toggle it. List continuation accepts tabs after markers. Shift+Tab
returns a nested item to its parent’s indentation. The change is undoable and saved with the note.

In a block quote, Preview shows the `>` markers on the line you’re editing
and vertical bars on the others. **Enter** continues the quote and any
list inside it. Enter on an empty item drops the list marker. Enter on an
empty quote line exits one level and leaves a blank separator.
**Shift+Enter** stays in the quote without adding another list marker.

In Source, **Enter** inside fenced code preserves indentation and treats
list markers as literal text.
In both modes, **Enter** and **Tab** respect code indentation inside nested
fences. Task checkboxes and their click targets scale with Preview zoom.
In Preview, click inside a fenced code block to edit it with syntax
highlighting. **Enter** keeps indentation, **Shift+Enter** starts at column
one, and Markdown characters stay literal. Arrow keys skip the fences.
Press **Down** (Vim **j**) at the end of a code block or table to continue
writing below it. **Up** returns to the last row. Formatting shortcuts work
on the new line before you type.
Typing a closing fence immediately restores Markdown formatting below it.
The closing line stays editable until you leave it. Press **Enter** there
to start a line outside the block. Use **Source** to edit hidden fences
or the language label.
In Preview, **Ctrl+Left** and **Ctrl+Shift+Left** skip the language label.
Vim word motions (**w**, **e**, **b** and their uppercase forms) cross
hidden fences to reach the surrounding text.

Click a cell in a top-level table to edit it in Preview. **Tab** and
**Shift+Tab** select the next or previous cell. **Enter** selects the cell
below. Going past the last cell with Tab or past the bottom with Enter
adds a row. Shift+Tab from the first cell adds a new header. **Shift+Enter**
inserts a line break (`<br>`), and **Up** / **Down** move between visual
lines inside a multiline cell before stepping to adjacent rows. At a soft
wrap the caret sits at the start of the continuation line. Vim counts
(such as **2j**) include explicit cell breaks. **Shift+Click**
inside the active cell extends its text selection instead of starting a
single-cell grid selection. Hover over a row and click **+** at the
right to add a column or below the last row to add a row. Right-click a
cell to insert or delete rows and columns or change column alignment.
Use Source to edit the pipes directly.

Hover over a row or the header to reveal the dotted handles. Click the
handle on the left to select a row or the one above a column to select it.
Drag a handle to move the row or column to the highlighted boundary.
Column alignment moves with the column.
Clearing an edge cell adds an outer pipe when needed to keep columns in place,
including when you delete the cell text in Vim Visual mode.
When you promote a row to the header, missing cells stay empty and extra
values share the last heading, separated by literal pipes.

Drag across cells or **Shift+click** another cell to select a rectangle.
**Shift+Arrow** extends the rectangle from a cell boundary. Copy and cut
put a Markdown table on the clipboard. Paste a Markdown table or tab-separated
cells to fill a range, adding rows or columns as needed. **Delete** clears
the selected cells. **Ctrl+B** and **Ctrl+I** format their contents.
**Esc** returns to the cell. Each change takes one undo step.

**Ctrl+A** selects the active cell’s text, the whole table when a rectangle
is selected, or the whole note outside a table. Shift+Arrow extends a selection across
paragraphs. When replacing rendered text, use **Source** if formatting hides
the selection boundaries or the same text occurs in multiple places.

## Usage

Download the [Windows x64 installer or Linux x86_64 tarball](https://github.com/JorgeAgar/mdeditor-rs/releases/latest).
See the [installation guide](docs/releases.md) for system requirements and checksums.

To build locally, install Rust, NASM on x86 or x86-64, and the [platform libraries](docs/contributing.md).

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
selection. Long lines scroll horizontally in Source. Editing requires UTF-8.

**Save** checks for conflicting file contents, writes a temporary file and
then replaces the original. **Save As** requires a new filename. If a file
changed elsewhere, use Save As to keep both copies. Close and quit pause
on a dirty tab so you can save, discard or cancel. When closing the window
or quitting, Save and Discard continue through the remaining unsaved tabs.
Cancel stops the close.
A window close or quit request dismisses Settings without applying its draft
so the unsaved document prompt is immediately visible. Switching, reloading
or closing a tab dismisses its context menu.
There is no autosave. **F5** refreshes local images even with unsaved
edits. Reloading unchanged Markdown keeps the current view and undo history.

### Fonts and PDF (experimental)

- Open **Settings** (gear), choose **Reading & interface font** or **Source & code font**,
  then type to filter installed families in the dropdown. Each search starts
  at the top of the list. Esc closes the list
  without leaving Settings. The selectors shorten long names to fit.
  Click a name and choose **Save**. **Automatic**
  restores the environment overrides and platform defaults.
- Click the **Export to PDF** icon (document with a down arrow) and choose a destination ending in `.pdf`. Widen the
  window to at least 460 px to see the PDF button. A successful export shows
  a notification in the bottom-right corner of the document for three seconds. Click it to
  dismiss it early. Both top positions stay below the toolbar. Choose any corner in **Settings → PDF notification**.

#### Optional PDF exporter

Release packages include `mdeditor-pdf` beside `mdeditor` (`mdeditor-pdf.exe`
on Windows), so PDF export works out of the box. When building from source,
the default build produces only the editor; build the standalone helper and
keep it beside the editor or in an absolute directory on your PATH.

```sh
cargo build --locked --release -p mdeditor-pdf
# Alternatively, install just the helper in Cargo's bin directory:
cargo install --locked --path crates/mdeditor-pdf
```

The helper renders PDFs directly with `krilla` and bundled compressed
Libertinus Serif and DejaVu Sans Mono fonts. No separate Typst or LibreOffice
installation is needed. Export includes unsaved edits, uses the selected fonts
where available and lays out numbered A4 pages with 20 mm margins. The helper
checks bundled fonts before scanning system fonts. Local images in their own
paragraphs, display math and Mermaid are supported. Remote and unreadable
images become text placeholders. Inline images use the preview's text
representation. Mermaid measures labels with the print font and keeps flowchart
titles clear of arrows. Long unbroken words can wrap in prose and table cells
without adding invisible characters. Long code lines wrap without adding
invisible characters. Code tabs advance to four-column stops. List markers follow the first item
block across page breaks, and tall table headers flow across pages. Local
AVIF stills are embedded. Footnotes, linked images and links to headings remain
clickable. PDF links accept any capitalization of HTTP, HTTPS and mailto.
Tagged PDF exports retain heading levels, lists, tables, quotes, code and
image descriptions. Arabic text can use Noto Sans Arabic as a fallback
to keep words together when copied from the PDF.
Local SVG images can use installed system fonts even in ASCII-only documents.
Install system fonts for scripts outside the bundled fonts' coverage. The print
layout can differ from the screen.

The helper also works without the editor. A file defaults to a sibling
`.pdf`. Use `-` for stdin or stdout and `--base-dir` for relative images.

```sh
mdeditor-pdf notes.md
mdeditor-pdf notes.md -o report.pdf --page-size Letter --margin 15mm
mdeditor-pdf - --base-dir examples --font "Inter" --code-font "JetBrains Mono" -o demo.pdf < examples/demo.md
```

| Key                                  | Action                                    |
| ------------------------------------ | ----------------------------------------- |
| `Ctrl+,` / `Cmd+,` | Open Settings |
| `Ctrl++` / `Ctrl+=` | Zoom in |
| `Ctrl+-` | Zoom out |
| `Ctrl+N` / `Cmd+N` | New draft |
| `Ctrl+F` | Find in the active tab (shortcut only). Enter goes forward, Shift+Enter goes back, Esc closes. |
| `Ctrl+E` / `Cmd+E` | Toggle Source and Preview |
| `Ctrl+S` / `Cmd+S` | Save |
| `Ctrl+Shift+S` / `Cmd+Shift+S` | Save As |
| `Ctrl+O`                             | Open files (native file picker)           |
| `Ctrl+W`                             | Close tab (closes the window if empty)    |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`        | Next / previous tab                       |
| `Ctrl+1 Ctrl+2 Ctrl+3 Ctrl+4 Ctrl+5` | Switch to tabs 1–5 by position |
| `Ctrl+6 Ctrl+7 Ctrl+8 Ctrl+9 Ctrl+0` | Switch to tabs 6–10 by position |
| `Ctrl+PgDn` / `Ctrl+PgUp`            | Next / previous tab                       |
| `Ctrl+R` / `F5`                      | Reload                                    |
| `Ctrl+Q`                             | Quit                                      |
| `Ctrl+C` / `Ctrl+A`                  | Copy the selected text / select all       |
| `Esc`                                | Render the active block, close the menu, or clear selection |
| `↑ ↓` `PgUp PgDn` `Home End` | Scroll when no block has focus |
| `Cmd+O` / `Cmd+W` (macOS)          | Open files / close tab                    |
| `Cmd+R` / `Cmd+Q` (macOS)          | Reload / quit                             |
| `Cmd+Shift+]` / `Cmd+Shift+[` (macOS) | Next / previous tab                     |
| `Cmd+C` / `Cmd+A` (macOS)          | Copy the selected text / select all       |
| Middle click on a tab                | Close it                                  |

Find ignores case and wraps at either end. Preview searches selectable text
within each paragraph, heading, cell or code block. Source searches the raw
Markdown, including unsaved edits. Rebind **Find** in Settings to use it in
Vim Normal and Visual modes, where Ctrl+F pages down.

### Settings

Click the gear in the tab bar or press **Ctrl+,** (**Cmd+,** on macOS).
The Settings header shows the app version on release builds and `preview build`
otherwise. Use the **Theme** and **PDF notification** dropdowns to preview a
theme and choose a notification corner. Esc, clicking outside or scrolling
outside closes the menu without activating another setting.
Light mode uses higher contrast for links and highlighted code.
Choose **Save** to keep changes
across launches. **Cancel** restores the previous theme. Click a keybind and
press a new shortcut to reassign it. Esc cancels recording and **Reset all**
restores the default keybinds. Editing and selection shortcuts stay fixed.
Switching Vim mode cancels shortcut recording. With Vim off, a global
shortcut can take over a hidden Vim page binding. The displaced action stays
unbound until reassigned or reset. Font search ignores
shortcuts with Ctrl, Alt or Cmd.

Hold **Ctrl** and scroll to zoom the text in Preview and Source across all
tabs. Settings shows the percentage (50%–200% in 10% steps). Use **Reset**
for 100% and **Save** to keep the current zoom across launches.

**Tab title length** limits file names in the tab bar to 30 characters by
default. Longer names end in `...` within that limit. Use **−** or **+**
to choose 4–255 characters, then **Save**. **Reset** restores 30. The
window title keeps the full file name. Hover over a file tab for one second
to see its full path in a small tooltip.

Each numbered tab shortcut can be changed separately under **Keybinds**.
Positions count from the left, with Ctrl+0 selecting the tenth tab. Missing
positions do nothing. The shortcuts work with Vim mode on or off.

### Vim mode

Turn on **Vim mode** in Settings. Each tab starts in Normal and shows its
mode in the tab bar. Press Esc or Ctrl+[ to return to Normal. Source shows
the current line number and relative distances to other lines. In Preview,
once editing starts, each rendered row shows its source line or the active
caret line. Nested list items have their own relative numbers. Word motions
and Visual selections stay in Preview, including inside tables. Visual
commands operate on the Markdown source, so a selection can include hidden
markers. Use Ctrl+E to inspect them in Source.
Vim `:sort` preserves the final line ending.
Visual vertical motions retain their column across short lines in Source.
Clicking in Preview or navigating cells during Insert starts a new repeat
range. Normal and Visual modes block document editing shortcuts, and the
command bar keeps them out of the document. Visual `:w` and `:q` leave the
selection, and `:y` also copies it to the system clipboard.

With Vim enabled, open **Settings → Keybinds**, click **Vim page down**
or **Vim page up**, press a replacement shortcut and choose **Save**.
These shortcuts apply in Normal and Visual. **Reset all** restores Ctrl+J
and Ctrl+K along with the other defaults. In Insert, Ctrl+K adds a link.

These shortcuts follow the [Neovim cheatsheet](https://neovimcheatsheet.com/).

| Mode or task | Keys |
| --- | --- |
| Insert and Replace | `i I a A` insert before, at first nonblank, after or at line end. `o O` open below or above. `R` overwrites text. |
| Navigation | `h j k l`, `w b e` for words, `W B E` for whitespace-delimited words, `0 ^ $` for line boundaries, `gg G` for file boundaries, `:N` for line N, `%` for matching brackets, `{ }` for paragraphs. Use counts with `j k gg G`. |
| Pages | Ctrl+D/U moves half a page down/up. Ctrl+J/K moves a full page down/up, as does Ctrl+F/B. |
| Editing | `x dd dw d$ D` delete. `yy Y yw` yank. `p P` paste after or before. `cc C cw` change. `r` replaces one character, `~` swaps case, `J` joins lines and `.` repeats a change. `u` undoes and Ctrl+R redoes. F5 reloads. |
| Visual | `v`, `V` or Ctrl+V select by character, line or block. Move to extend. `d x y c` delete, yank or change. `> <` shift indentation. `u U` change case. `gv` restores the last selection. |
| Command | Press `:`, type a command and press Enter. Supports line numbers, `:w`, `:q`, `:sort` and literal `:s/old/new/g` (omit `g` for the first match per line). Visual `:` supplies the range and also accepts `d y > <`. |

## Preview

In both Source and Preview, the mouse wheel moves the page on the first
frame and glides the rest of the way over 90 ms. A typical three-line notch
moves 96 pixels. Touchpad swipes slow to a stop after you lift your fingers.
Click to stop scrolling.
Typing or moving the caret also stops the glide. In Preview, you can drag
the scrollbar or click its track to move a page.

Text can be selected with the mouse, across paragraphs, lists, tables and code
blocks: drag over it, double-click a word, triple-click a line, or
Shift+click to extend. `Ctrl+C` copies it as plain text (table cells are
separated by tabs). Right-click selected text for Copy, including inside a table cell.
Outside tables the menu also offers Select All.
On Linux the selection is also the primary selection, so a middle click
pastes it elsewhere. Double-click a word to copy it with **Ctrl+C**, even
in the active Preview row. Dragging across a link selects it instead of following
it.

Code blocks are syntax highlighted (hover a block to copy its contents from the
top-right corner), and ```` ```mermaid ```` blocks are drawn as diagrams. Math
is supported: inline `$…$` becomes Unicode text (`x²`, `α ≤ β`), while `$$…$$`
and ```` ```math ```` blocks are typeset like KaTeX.
When editing, underscores inside inline math stay literal. A line of three
or more dashes below quoted prose separates paragraphs, including in callouts.
Editing or undoing a divider updates the quote, list item or footnote
immediately, including dividers made with asterisks or underscores.

In Mermaid flowcharts, subgraph titles sit at the top left of the group
with space above the first node so incoming arrows stay clear of the text.
The title background follows the subgraph’s fill color.

Mermaid diagrams and display formulas follow the document zoom. Hold
**Ctrl** and scroll to resize them along with the text. Use **Shift** and
scroll to move horizontally across a wide graphic. Preview sizes the bitmap
for the widest document column at the current zoom and display scale, so a
large diagram can fit the page without a full-size texture.

Standalone images load from local files or HTTP(S) URLs in the background,
with alt text shown if loading fails. AVIF stills render in Preview.
Animated GIFs play, a linked image (such as a CI badge) opens its link when clicked, and reloading reads changed local
images again (`Ctrl+R` reads all of them).

You can also drag files onto the window. Clicking a link to a local `.md` file
opens it in a new tab, `#anchor` links scroll to the matching heading (repeated
headings are `#name-1`, `#name-2`…, as on GitHub), and footnote references
jump to their footnote. Clean tabs in Preview reload automatically when they change on
disk unless a block is being edited.
If a file disappears, Preview keeps the last copy and shows a warning
after any earlier notice is dismissed.
Restoring the file reloads it. For an unchanged read error, press **F5**
to retry after fixing permissions. Scrollbar clicks account for notices.

`-n` / `--new` starts a separate instance. `MDVIEW_FONT` and `MDVIEW_MONO_FONT`
override automatic font selection. macOS prefers Helvetica Neue when Inter and IBM Plex Sans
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
- **Parsing on demand.** Typing updates the source buffer. Leaving an edited
  block or returning to Preview parses changed text once. Each frame reuses the parsed blocks.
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
- **Graphics memory.** Toolbar and code icons share a bounded cache.
  Linux reserves smaller Vulkan buffers for text and image uploads.
  The [GPUI fork notes](docs/gpui-fork.md) describe how to measure the editor and driver separately.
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
src/main.rs      startup, single-instance socket, preferences, font pick
src/cli.rs       argument parsing, help text, socket message format
src/viewer.rs    window: tabs, actions, live reload, drag & drop
src/viewer/      source buffer, native text input, settings, Vim, file actions and tests
src/tabs.rs      the tab list and active tab
src/links.rs     link routing (anchors, other Markdown files, URLs)
src/rows.rs      virtualized list rows (splits large tables, lists, code and quotes)
src/selection.rs text selection: positions in the document, hit-testing, copied text
src/graphics.rs  display math and Mermaid -> images, rendered in the background and cached
src/render.rs    block model -> GPUI elements
src/theme.rs     light/dark palettes (system appearance by default)
crates/mdview-core/  the GUI-free core (no GPUI dependency, fast tests):
  src/markdown.rs   Markdown -> block model (pulldown-cmark)
  src/highlight.rs  syntax highlighting for code blocks (built-in lexers)
  src/latex.rs      inline math -> Unicode text
crates/mdeditor-graphics/  shared SVG generation for math and Mermaid
crates/mdeditor-pdf/  optional standalone PDF exporter and CLI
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

Windows CI checks GPU presentation and records startup
timings and light/dark screenshots; see [validation evidence](docs/testing.md#native-validation-evidence).

On Windows, the initial window fits smaller desktops so its native title bar
and controls remain on screen.
