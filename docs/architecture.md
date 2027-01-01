# Architecture

## Repository layout

```
.
├── src/
│   ├── main.rs        Entry point: IPC/events, preference loading, font choice, window creation
│   ├── platform/      OS integration; unix.rs owns Unix sockets, windows.rs owns named pipes, windows_path.rs simplifies verbatim paths, mac.rs handles Finder/Dock
│   ├── cli.rs         Argument parsing, help text, socket directory and message format (GUI-free)
│   ├── viewer.rs      The `Viewer` view: tabs, actions, live reload, drag & drop, file loading
│   ├── viewer/        buffer.rs (history, UTF-8, saving), editor.rs (input and drawing), completion.rs (image paths), files.rs (tab actions and toolbar), find.rs (in-tab search), export.rs (PDF), position.rs (scroll mapping), live.rs (editable row), code.rs (fenced code body), table.rs (cell navigation and grid actions), table/grid.rs (rectangular selection, clipboard and reordering), inline.rs (display offsets), commands.rs (Markdown editing), settings.rs (preferences and key bindings), vim.rs (modal input), vim/ (motions and selections)
│   ├── tabs.rs        `Tabs<T>`: the tab list and active index (GUI-free, unit-tested)
│   ├── graphics.rs    Display math and Mermaid → images: background rendering + LRU cache
│   ├── render.rs      Block model + rows → GPUI elements; link handling
│   ├── rows.rs        `Rows`: splits large top-level blocks into virtualized list rows, and finds the scroll row again after a reload (GUI-free, unit-tested)
│   ├── scroll.rs      Smooth wheel glides, touchpad flings, scrollbar geometry (GUI-free, unit-tested)
│   ├── selection.rs   Text selection: positions in reading order, hit-testing rules, copied text (GUI-free, unit-tested)
│   ├── http.rs        Lazy HTTP(S) image transport on the blocking pool
│   ├── links.rs       Link routing (`classify_link`), percent-decoding, anchor and footnote lookup (GUI-free)
│   └── theme.rs       Light and dark palettes
├── crates/mdview-core/  The GUI-free core, a separate crate so it can't depend on GPUI
│   └── src/
│       ├── markdown.rs    Markdown → block model (pulldown-cmark), plus parser tests
│       ├── highlight.rs   Syntax highlighting for code blocks (hand-written lexers)
│       └── latex.rs       Inline math: LaTeX → Unicode text
├── crates/mdeditor-graphics/  RaTeX and merman SVG generation shared by both binaries
├── crates/mdeditor-pdf/       Standalone CLI, font catalog, media loader, batched SVG renderer and direct krilla PDF engine
├── crates/gpu-alloc/  Vulkan allocator with smaller pools for the editor
├── crates/gpui/       Vendored GPUI 0.2.2 with startup fixes (see gpui-fork.md)
├── patches/           Those fixes as a diff against upstream GPUI
├── examples/          Sample Markdown files for manual testing
└── docs/              This documentation
```

## Modules and dependencies

```mermaid
flowchart TD
    main["main.rs<br/>startup, IPC, preferences"]
    cli["cli.rs<br/>parse_args(), runtime_dir(), fallback_dir(), encode/decode_paths()"]
    viewer["viewer.rs<br/>Viewer: tabs, actions, reload"]
    tabs["tabs.rs<br/>Tabs: list + active index"]
    subgraph core["crates/mdview-core (no GPUI)"]
        markdown["markdown.rs<br/>parse() → Document"]
        highlight["highlight.rs<br/>highlight() → Vec of Highlight"]
        latex["latex.rs<br/>to_unicode() → MathText"]
    end
    graphics["graphics.rs<br/>element() → image, async + cached"]
    ratex[("RaTeX<br/>(KaTeX port)")]
    merman[("merman<br/>(Mermaid)")]
    resvg[("resvg")]
    render["render.rs<br/>render_row() → AnyElement"]
    rows["rows.rs<br/>Rows::from_document()"]
    scroll["scroll.rs<br/>Motion, thumb(), locate()"]
    selection["selection.rs<br/>Selection, pick(), copy_text()"]
    links["links.rs<br/>classify_link() → LinkTarget<br/>heading_place(), footnote_place() → Place"]
    theme["theme.rs<br/>Theme"]
    gpui[("crates/gpui<br/>GPUI (vendored)")]
    cmark[("pulldown-cmark")]

    ipc["platform IPC<br/>Unix sockets / Windows named pipes"]
    mac["platform/mac.rs<br/>Finder/Dock event hooks and menus"]
    main --> mac
    main --> ipc
    ipc --> cli
    main --> cli
    main --> viewer
    viewer -->|Find shortcut| find["find.rs: query and current match"]
    find -->|Preview text and positions| selection
    find -->|Source text and selection| buffer
    viewer -->|Click or type in Preview| live["live.rs: editable Markdown row"]
    live --> table["table.rs: cell ranges, navigation and row/column edits"]
    table --> grid["table/grid.rs: cell rectangles, clipboard and drag handles"]
    grid -->|One edit per operation| buffer
    grid -->|GridPaint| render
    table --> buffer
    table -->|table_cells| markdown
    live --> code["code.rs: fenced body and active chunk tokens"]
    code -->|Possible closing fence on an edited line| markdown
    code --> position
    code --> inline
    live --> inline["inline.rs: displayed text and source offsets"]
    markdown -->|EditSpan| inline
    editor --> commands["commands.rs: list continuation, pairing and formatting"]
    commands -->|Quote prefixes| inline
    commands --> buffer
    live --> position
    live --> buffer
    live -->|Other rows| rows
    viewer --> editor["Source: visible source lines"]
    editor --> completion["completion.rs: image path suggestions"]
    live --> completion
    completion -->|Check code blocks and inline code in both views| markdown
    completion -->|Replace filename and keep query and fragment| buffer
    editor -->|Check fenced code before continuing lists| markdown
    markdown -->|Block and child byte offsets| position["position.rs: map the top visible passage"]
    rows --> position
    position <-->|Source line| editor
    position <-->|Row and offset| viewer
    editor --> buffer["Buffer: source, line starts, undo and redo"]
    buffer -->|Preview when changed| markdown
    buffer -->|Save| disk["Temporary file and atomic replacement"]
    viewer -->|SelectTab by position| tabs
    main --> gpui
    gpui -->|Linux Vulkan| blade["Blade"]
    blade --> allocator["gpu-alloc: staging buffers and textures"]
    viewer --> markdown
    viewer --> rows
    editor --> scroll
    viewer -->|Wheel, track clicks and touchpad input| scroll
    viewer --> selection
    render --> selection
    selection --> markdown
    viewer --> render
    main --> settings
    viewer --> files["viewer/files.rs<br/>Save and resume tab, window or quit requests"]
    viewer --> settings["viewer/settings.rs<br/>Preferences and modal"]
    viewer --> export["viewer/export.rs<br/>On-demand snapshot"]
    export -->|Markdown on stdin| helper["mdeditor-pdf<br/>Protocol 1"]
    helper --> markdown
    helper --> svggen["mdeditor-graphics<br/>RaTeX, merman and flowchart titles"]
    graphics --> svggen
    helper --> krilla["Direct layout, shaping and tagged krilla PDF"]
    krilla -->|stdout| pdf["Signature check and atomic replacement"]
    settings -->|Installed families| main
    settings --> theme
    settings -->|Document zoom| render
    viewer --> vim["viewer/vim.rs<br/>Normal, Insert, Replace, Visual, Command"]
    vim --> motion["vim/motion.rs<br/>graphemes and destinations"]
    vim --> visual["vim/visual.rs<br/>selection ranges and commands"]
    visual -->|Source ranges per line| live
    live -->|Visible selections and nested list positions| render
    viewer --> theme
    rows --> markdown
    rows --> highlight
    render --> markdown
    render --> rows
    render --> theme
    render --> links
    viewer --> links
    links --> markdown
    links --> rows
    http["http.rs<br/>lazy HTTP(S) image transport"]
    main --> http
    http --> gpui
    render --> gpui
    viewer --> gpui
    markdown --> cmark
    markdown --> highlight
    markdown --> latex
    theme --> highlight
    render --> graphics
    graphics --> ratex
    graphics --> merman
    graphics --> resvg
    graphics --> gpui
```

Rules that keep this structure simple:

- **`markdown.rs`, `highlight.rs` and `latex.rs` know nothing about GPUI.**
  They live in their own crate, `crates/mdview-core`, which doesn't depend on
  GPUI, so the compiler enforces this. They turn text into plain data
  (`Document`). That keeps them fast, easy to unit-test (`cargo test -p
  mdview-core` builds and runs in seconds) and safe to run on any thread. The
  app re-exports them at its crate root, so app code still writes
  `crate::markdown`.
- **`render.rs` only reads that data.** It never parses Markdown again. It's
  the only place where Markdown concepts become visual elements.
- **`viewer.rs` owns all state**: tabs, which tab is active, scroll positions
  and file modification times.

## Data model

The parser output is a tree of `Block`s. Inline formatting is flattened into
`RichText`: one `String` plus non-overlapping style spans. Every type of the
model derives `PartialEq`, `Eq` and `Hash` on its content, so a reload can
find the same block in the new document.

```mermaid
classDiagram
    class Document {
        blocks: Vec~Block~
    }
    class Block {
        <<enum>>
        Heading(level, RichText, slug)
        Paragraph(RichText)
        Images(Vec~Image~)
        Code(lang, code, highlights)
        Quote(Option~Callout~, Vec~Block~)
        List(start, Vec~ListItem~)
        Table(aligns, header, rows)
        Footnote(label, Vec~Block~)
        Math(Arc~str~)
        Mermaid(Arc~str~)
        Rule
    }
    class ListItem {
        checked: Option~bool~
        blocks: Vec~Block~
    }
    class Image {
        url: String
        alt: String
        link: Option~String~  [![alt](url)](link)
    }
    class RichText {
        text: String
        spans: Vec~Span~
        links: Vec~Link~
    }
    class Link {
        <<enum>>
        Url(String)
        Footnote(label)
    }
    class Span {
        range: Range~usize~
        style: u8  BOLD|ITALIC|STRIKE|CODE|LINK
        link: Option~u32~
    }
    Document --> Block
    Block --> ListItem
    Block --> Image
    Block --> RichText
    ListItem --> Block
    RichText --> Span
    RichText --> Link
```

Top-level blocks are projected into display rows by `rows.rs` (see
[rendering.md](rendering.md)): simple blocks become one row, while tables,
lists, large code blocks and multi-block quotes are split into multiple rows
so virtualization keeps scrolling smooth. Blocks nested inside a list item or
quote child are drawn as part of their parent's row.

The editor parser recognizes dash rules inside quotes and callouts. Preview
resolves dividers inside quotes, list items and footnotes. Edits immediately refresh
the block structure, including on undo. Inline
edit spans use the same math parsing as Preview so math delimiters protect
emphasis characters. Highlighting tracks multiline Rust strings, Go raw
strings, C++ digit separators and escaped quotes in shell words.

## Runtime state

The tab strip scrolls horizontally within the space left by the fixed
Source/Preview icon. These controls are siblings in the toolbar. The tab label uses at most
`tab_title_limit` grapheme clusters (4–255, default 30), including the three
trailing dots for longer names. Tab.title keeps the full name.
Hovering over a file tab for one second shows its full path from Tab.path.
Unsaved drafts have no path and skip the tooltip. Narrow
windows can truncate labels further to keep the close control reachable. The viewer reveals
the active tab on activation, resize, a title limit change or a dirty state change.
It rechecks the measured bounds after the first layout or a narrower
resize. Other redraws leave manual scrolling alone.

```mermaid
classDiagram
    class Viewer {
        tabs: Tabs~Tab~
        tab_scroll: ScrollHandle
        revealed_tab: ID, width and dirty state, cleared on title limit change
        focus: FocusHandle
        fonts: Fonts
        window_title: SharedString
        last_open_dir: Option~PathBuf~
        thumb_drag: Option~ThumbDrag~  scrollbar thumb being dragged
        selecting: Option~u64~  tab whose text the mouse is selecting
        menu: Option~Point~  where the context menu is open
    }
    class Tab {
        path: PathBuf  canonical
        base_dir: Arc~Path~
        title: SharedString
        doc: Arc~Document~
        rows: Arc~Rows~
        code_scroll: CodeScrollMap  shared horizontal scroll per split code block
        shown: ShownMap  last image of each math or diagram block
        mtime: Option~SystemTime~
        missing_notice: bool
        list: ListState  scroll + measured heights
        scroll_rest: f32  rest of a key scroll, either way, for later frames
        motion: Motion  shared by Source and Preview
        selection: Option~Selection~  cleared on reload
        hits: Hits  texts the last frame drew, for the mouse
    }
    class Tabs~T~ {
        items: Vec~T~
        active: usize
    }
    Viewer --> Tabs
    Tabs "1" --> "*" Tab
```

- Paths are canonicalized (`normalize`), so opening the same file twice just
  switches to its tab (`Tabs::activate_first`). On Windows, `normalize` strips
  the `\\?\` verbatim prefix from ordinary drive and UNC paths within `MAX_PATH`
  so relative Markdown image and link joins keep Win32 path normalization.
- Opening several paths (at startup, from a second `mdeditor` launch, or from
  the open dialog) handles them in order so the last path ends up active,
  whether it was already open or not (`Viewer::show_path`, used by
  `Viewer::new` and `Viewer::open_paths`).
  Paths delivered after startup skip directories (`viewer::openable`, used by
  `Viewer::open_paths` and by `deliver_paths` when it recreates a closed
  window), whereas startup loads every CLI argument, showing an error tab for
  a directory.
- Closing a tab keeps the active tab if it's still open. Closing the active
  tab activates its right neighbor, or its left one if it was the last
  (`Tabs::close`). Next/previous tab wrap around.
- `Tab::replace` swaps in a newly parsed document and keeps the scroll
  position on the same block, found by content: blocks inserted, deleted or
  resized above it, or edits to the block itself, don't move the reader to
  another section (`Rows::remap_row`, see [rendering.md](rendering.md)). Edited
  math and diagram blocks keep their previous image while they render again
  (`Shown::carry_over`, see
  [rendering.md](rendering.md#images-rendered-in-the-background)). Live
  reload and `Ctrl+R` both use it for changed files. Explicit reload skips
  replacement when the buffer is dirty or matches the bytes on disk. This
  keeps the editing mode, history and caret intact. Then `forget_images` drops the document's
  local images from GPUI's cache so they're read again: all of them for
  `Ctrl+R`, and those whose on-disk state changed (appeared, vanished, or
  changed mtime/size) for live reload (see
  [rendering.md](rendering.md#markdown-images)).
- The open-file dialog (`Ctrl+O` / `Cmd+O`, `viewer::prompt_open`) starts in
  the active tab's parent directory, falling back to `last_open_dir`
  (in-memory only, updated as files are opened) and then the process working
  directory. The app-level handler in `serve_paths` sends selected paths
  down the IPC path channel. Cancellation is silent. A failed picker shows
  a dismissible warning even when the window has no tabs.
- A link into an open Source tab uses the current buffer's heading position
  and reveals the caret. Vertical movement retains the preferred grapheme
  column across short lines. Vim repeat records inserted text on both sides
  of the caret so it includes closing delimiters.

### PDF export

The **Export to PDF** button, mode switch and code copy buttons share
a cache of up to 16 icons keyed by kind, theme and display scale. Hover
over the document with a down arrow to see its label.

The editor checks for the helper when export is clicked, before opening the
save dialog, first beside the running executable and then in absolute PATH
entries. There is no implicit working-directory search or automatic download.
It snapshots an existing buffer at click time, including unsaved edits. For a
lazy preview it reads the file on the blocking pool after the save dialog and
rejects a changed modification time. Cancellation does not load a buffer or
start a process.

Protocol 1 invokes `mdeditor-pdf --protocol 1 --base-dir DIR --font NAME
--code-font NAME - -o -` without a shell. The editor pipes Markdown to
stdin, directs stdout to a temporary file beside the destination and reads
diagnostics from stderr. Only a successful exit and a PDF signature allow
atomic replacement. Errors stay with the originating tab. Success shows a
toast anchored inside the document viewport, below the tabs and toolbar. A click
dismisses it, and another success restarts its three-second timer. Settings
stores the corner in `toast_position` (`top-left`, `top-right`, `bottom-left`
or the default `bottom-right`).

The helper calls `parse_editor` (streaming `pulldown-cmark` events with
two-event lookahead and dropping the raw Markdown bytes immediately) to reuse
`mdview-core`'s built-in syntax highlighter, then `layout.rs` streams laid-out
blocks one page at a time directly into `krilla` and `svg_render.rs` (falling
back to `krilla-svg` for gradients, masks, patterns, blend modes and embedded
SVG images), dropping the parsed AST, font catalog, and scratch buffers before
final PDF serialization. When a document contains forward heading or footnote
links, a geometry-only dry-run pass resolves destination coordinates first
without shaping glyphs. Tables measure column widths directly from parsed
cells and stream one body row at a time. Top-level LTR text blocks pre-shape
through a bounded 16-block pipelined ring buffer concurrently with page
emission. The layout records group boundaries for headings, paragraphs, lists,
tables, quotes and code, batching consecutive glyph runs inside the same group
under one marked content span. The PDF writer keeps the tag stack across pages
and marks page numbers and rules as artifacts. Figures carry the image
description or the source of a diagram or formula. Arabic fallback prefers Noto
Sans Arabic when installed so PDF readers can extract words on one baseline.
Heading slugs become PDF named destinations and outline bookmarks. Footnote
links use a separate namespace with Unicode case folding. Resolved fragments
and supported external links also work on standalone images. Tab expansion runs
after syntax slicing at four-column stops. List markers wait for the first
block to paginate. Oversized table headers use the same page slices as
oversized body rows. Text is shaped with cached `rustybuzz` faces and
`ShapePlan`s (reusing per-thread buffers, with bidirectional reordering via
`unicode-bidi`), and long unbroken words or code lines wrap at grapheme
boundaries without inserting invisible characters.
`media.rs` reads local images relative to the document and never downloads
remote images. Valid JPEG images within 1200 × 1600 pixels keep their original
encoding after marker-framing validation without decoding pixels; non-interlaced
PNGs stream directly via `png` (with scanline box-filter downscaling when
larger than 1200 × 1600 so full-resolution frames are never allocated), reusing
pooled pixel buffers and splitting RGBA alpha lazily; other raster formats and
AVIF stills (using the same decoder as Preview) decode once, compact RGBA in
place, and pass pixels to `krilla` via `CustomImage` with a fast content hash
and without PNG re-encoding. Deduplicated math, Mermaid diagrams, SVGs (parsed
once into `usvg::Tree` with `<filter>` groups pre-rasterized in place), and
local images pre-render with bounded two-worker concurrency (running Mermaid
graph layout before parallel `usvg` parsing when several diagrams appear) and
are evicted from the media cache on their last use. Shared SVG generation
handles display math and diagrams, with source text as fallback; both renderers
reposition subgraph titles after layout. `fonts.rs` embeds Libertinus Serif and
DejaVu Sans Mono faces decompressed from the bundled `.zlib` assets at build
time (`build.rs`) into static read-only data so bundled faces use zero heap
copies, warming used styles in parallel, probing targeted system font paths and
caching per-face cmap page coverage before scanning all system fonts via
`fontdb`. On Linux glibc, `mdeditor-pdf` caps malloc arenas (`M_ARENA_MAX = 4`)
to avoid multi-megabyte per-thread arena retention. Local SVGs containing
`<text>` load the system font catalog because their text is absent from the
Markdown source, reusing any system catalog already loaded. External links
match HTTP, HTTPS and mailto without regard to ASCII case and retain the
original destination. Mermaid blocks share a reusable `MermaidRenderer` with a
lock-free width callback backed by the selected regular and bold faces, and
the same font catalog feeds `svg_render.rs` and text shaping. GPUI never
crosses the process boundary, and the default Cargo build targets the editor
only.

### Settings and input

The preload worker reads `mdeditor/settings.json` under XDG_CONFIG_HOME
(default `~/.config`), macOS Application Support or Windows APPDATA.
Preferences are installed before the first frame and shared with reopened
windows. Missing or invalid JSON falls back to defaults. The settings panel
shows the compile-time release version (or `preview build` for non-release
builds, determined in `build.rs`), previews a draft palette and isolates key
recording with a GPUI key context. Theme and PDF notification share a dropdown
control. Only one menu opens at a time. Esc dismisses it without closing Settings.
Both font pickers anchor a scrollable, searchable list below the same style of
trigger. The settings body stays mounted behind a transparent layer that consumes
outside clicks and scrolls. Resizing dismisses the open menu. Each picker owns
its scroll position, caches lowercase names and renders only visible rows using
GPUI’s uniform list. Editing the filter resets the list to the first result.
Save replaces the JSON file atomically before applying the draft. Keybind
overrides map each default stroke to a replacement, so aliases remain independent.
Ctrl+1 through Ctrl+9 and Ctrl+0 dispatch SelectTab with indices 0–9 in both
views, independently of Vim. Tabs ignores missing positions. When an existing
binding uses a digit, the new tab action inherits the freed shortcut.

The optional `ui_font` and `mono_font` family names take priority over
environment overrides when installed. The picker builds its searchable
list on demand. Saving a font change resets cached row measurements and
keeps the logical scroll position and editing buffers.

Document zoom is shared by tabs. Shortcuts and Ctrl+wheel change it for the
session. Settings saves the percentage in `zoom` and limits it to 50–200
in steps of 10. Changing zoom invalidates list measurements and code widths
while keeping the top row. Source scales its glyphs and line geometry together.

The Find shortcut (Ctrl+F by default) opens a single-line query in the
active tab. While open, GPUI text input targets a separate query buffer.
Preview finishes any live row and searches selectable pieces without loading
Source. Source searches its current buffer directly. Query edits rebuild
case-insensitive literal matches. Enter and Shift+Enter cycle through them
using the view's selection and scroll handling. Escape, a click, a document
replacement or a change of tab or view dismisses Find. Vim Normal and Visual
retain Ctrl+F for paging. A custom Find binding works in those modes too.

The optional Vim handler runs before editor keys. In Normal and Visual modes,
the configurable page shortcuts (Ctrl+J and Ctrl+K by default) map to
Ctrl+F and Ctrl+B. Settings stores them in the same keybind map but
keeps them out of the global GPUI bindings. Insert
keeps Ctrl+K for links. Toggling Vim cancels key recording. Assigning a
global shortcut while Vim is off clears any matching hidden page binding
in the draft. The loader preserves the empty string as an unbound action. The font picker ignores
Ctrl, Alt and platform shortcuts when filtering. Each lazy Editor owns its
mode, pending keys, repeat command and visual endpoints. The Viewer shares a
yank register across tabs. Insert accepts normal text input and Replace
overwrites graphemes up to the line boundary. On Escape, the buffer combines
adjacent typing edits for undo, preserving save boundaries. Other modes
consume text keys. Visual operations use source ranges, including a separate
range per selected row for blocks. Command mode handles a small set of Ex
commands. Source paints numbers only for visible lines, outside the scrolling
text mask. Preview projects Visual ranges through DisplayText for the active
row and rendered text on screen. Table word motions cross cells without
stopping at the pipes and exit past the table's outer lines (skipping the
hidden separator row on header-only tables). Vim `j`/`k`, counted `j`/`k`,
`a`/`A`/`I`, cell-safe `.` repeats, and Insert `Escape` inside Preview tables
stay clamped within the active cell bounds. Before layout, counted motions
use DisplayText to navigate explicit cell breaks. After layout, caret painting
and vertical motion share the start position of a wrapped cell line. Nested list items share a virtual row. Their document
paths identify individual source lines for clicks and gutter labels, whose
vertical positions come from the text layouts.
Vim tracks the replacement start when Preview clicks or cell navigation
move an insertion. Source vertical motions retain their preferred column in
Visual mode. The Vim handler consumes editing shortcuts before editor input,
ends Visual selections on Ex save and quit, and publishes Visual Ex yanks
to the clipboard.

## Threads

```mermaid
flowchart LR
    subgraph Main["Main thread (GPUI foreground)"]
        UI["Event loop, layout, rendering, Viewer state"]
    end
    subgraph Startup["Startup only"]
        P["preload: read settings and parse initial files"]
        G["Linux gpu_init: Vulkan instance + device"]
        PL["8 threads: one render pipeline each"]
    end
    subgraph Long["Long-lived"]
        IPC["IPC listener: Unix socket / Windows pipe"]
        BG["GPUI background executor<br/>(up to 4 threads on Linux)<br/>also renders math and diagrams"]
    end
    IPC -->|"mpsc channel: Vec of PathBuf"| UI
    P -->|"join() before the window opens"| UI
    G -->|"join() inside the platform client"| UI
```

- The startup threads are created once and joined. Their number doesn't depend
  on the machine; the operating system spreads them over however many cores
  there are.
- All `Viewer` state lives on the main thread. Work on other threads talks to
  it only through a channel (`futures::channel::mpsc`), or through
  `WeakEntity::update` from an async task.
- `graphics.rs` renders math and diagrams on the background executor and stores the
  result in a GPUI `Global` cache from the main thread, then notifies the
  `Viewer`. See [rendering.md](rendering.md#images-rendered-in-the-background).
- Live reload is an async task on the main thread: a 750 ms timer, then
  `stat()` on each clean, inactive Preview file. `FileResult` carries the
  pre-read timestamp even on failure, so a stable error document keeps its
  scroll position. A missing path clears the stamp and raises a warning
  while retaining the last document. The missing-file notice survives other
  warnings and can be dismissed independently. Reappearance reloads even at the same
  timestamp. Both tab and dialog notices shift the scrollbar origin.

## Single-instance protocol

`platform/unix.rs` implements it; `cli.rs` holds the pure parts (where the
socket lives, the message format).

**Where.** The socket is `mdeditor-2.sock` in `$XDG_RUNTIME_DIR`
(`cli::runtime_dir`). The XDG spec makes that directory private to the user,
but mdeditor doesn't take it on trust: before every use it strips any trailing
`/` or `/.`, checks every ancestor up to `/` (owned by the current uid or
root, and writable by nobody else unless sticky, with no `..` components or
foreign-owned symlinks), and checks the directory itself with `lstat` (real
directory, not a symlink, owned by the current uid, mode 0700). When
`XDG_RUNTIME_DIR` is unset (always on macOS, often over SSH), empty or
relative, or fails that check (mdeditor then prints why), the socket is in
`$TMPDIR/mdeditor-$UID/` instead (`cli::fallback_dir`), with the same ancestor
and `lstat` checks. If a check fails, mdeditor prints why and runs as a
separate instance.

Since the directory and its ancestors are safe from other users, other users
can't connect to the socket or plant one, even in the moment between `bind()`
and the `chmod` that makes the socket mode 0600. The lock file is opened with
`O_NOFOLLOW | O_NONBLOCK`, verified via `fstat` as a regular file owned by
the user with no group or other bits, and `fchmod`-ed to `0600` if a
restrictive umask stripped owner permissions. This protects against other
users, not against processes running as the same user.

**Versions.** The `2` in `mdeditor-2.sock` (and `mdeditor-2.lock`) is the wire
protocol version, bumped with every incompatible change to the message.
mdeditor 0.2.0 and older used `mdeditor.sock` with one path per line. With
different names, an upgraded client and an older running instance (or the
reverse) don't see each other, so each launch opens its own window instead
of sending paths the other side would silently drop.

**Message.** The client writes one message and closes the connection: a
little-endian `u32` body length, then for each absolute path a little-endian
`u32` byte count and the path's raw OS bytes. An empty list just raises the
window. Paths are never empty and never contain NUL (neither can be a Unix
path), and a message carries at most `cli::MAX_PATHS` (65,536) of them; a
message that breaks these rules is dropped whole.
`cli::encode_paths` / `cli::decode_paths` implement it. Because it
carries the bytes and not a display string, every Unix path arrives exactly
as given: newlines, a trailing `\r` and non-UTF-8 bytes included.

**Limits.** The body is capped at `cli::MAX_MESSAGE` (16 MiB, like the
Windows pipe): the listener checks the header before it reads anything, and
a client with more paths than fit (or more than `MAX_PATHS`) opens its own
window. The listener reads one client at a time and gives each 2 seconds for
its whole message, so a client that stalls or trickles bytes can't block
later handoffs. Truncated,
oversized, malformed or late messages are dropped without stopping the
listener.

**Taking over.** Only a launch that can't connect takes the lock
(`flock` on `mdeditor-2.lock` next to the socket, which is never deleted). Under
the lock it connects again, because another launch may have just become the
server; if nobody answers, the socket is stale, so it removes it and binds its
own. Two launches started together therefore elect one server instead of
unlinking each other's socket. At exit, `cleanup()` takes the lock (and
leaves everything alone if it can't) and removes the socket only if its `(dev, inode)` is still the one this process
bound, so it can't delete a newer instance's socket.

```mermaid
sequenceDiagram
    participant C as mdeditor b.md (client)
    participant S as Socket
    participant L as IPC listener thread
    participant UI as Main thread (Viewer)

    C->>S: connect() (no lock)
    alt An instance is running
        C->>S: write(len, [len, bytes of /abs/path/b.md])
        C-->>C: exit(0) (~4 ms total)
        S->>L: accept() + read the frames (2 s deadline, 16 MiB cap)
        L->>UI: unbounded_send(paths)
        UI->>UI: open_paths() → new tab, activate_window()
    else Nothing answered
        C->>C: flock(mdeditor-2.lock)
        C->>S: connect() again
        alt Another launch became the server meanwhile
            C->>S: unlock, write(message), exit(0)
        else Still nobody (missing or stale socket)
            C->>C: remove the stale file, bind() mode 0600, record (dev, inode), unlock
            C->>C: become the server
        end
    end
```

`-n` / `--new` skips the protocol and doesn't bind the socket. That's useful
for benchmarks and debugging.

## Links

A right-click inside selected cell text keeps the selection and offers Copy
alongside the table actions. A click in another cell targets that cell.
Dragging from a link tracks source block starts across a pending reparse.
A live text drag publishes the primary selection on release, including
when the pointer has moved outside the document.

A clickable span of a `RichText` points into its `links`, a list of
`markdown::Link`s. Clicking a `Link::Footnote(label)` (a footnote
reference, `[^label]`) scrolls the current tab to that footnote's
definition, wherever it's nested (`links::footnote_place`, which matches
labels ignoring case, like pulldown-cmark). For a `Link::Url`,
`links::classify_link` decides what clicking it does (it returns a
`LinkTarget`, which `render::open_link` acts on):

| Link | Action |
| --- | --- |
| `#anchor` | Scroll the current tab to the heading whose slug matches, wherever it is nested |
| `http(s)://…`, `mailto:` | Open with the system handler (`cx.open_url`) |
| Relative or absolute `*.md` (with an optional `#anchor`) | Open in a tab (or switch to it), then scroll to the anchor |
| Any other local file | Open with the system handler (percent-encoded `file://…`) |

Anchor slugs follow GitHub's rules (`markdown::slugify`) and are matched
case-insensitively (`links::heading_place`). A repeated slug gets a numbered
suffix, as `github-slugger` does: the parser counts every heading in the
document, at any level or nesting depth, so the first `# Setup` is `#setup`,
the next `#setup-1`, then `#setup-2`, and a suffix that a heading already
uses (a literal `# Setup 1`) is skipped. Every slug in a document is
unique. A bare `#` matches no heading.

Any heading is an anchor target, including one nested in a quote, a list
item or a footnote, at any depth. `links::heading_place` returns a
`rows::Place`: the top-level block, plus which list item or quote child
holds the heading, because `rows.rs` gives each of those its own row.
`Rows::row_for_place` turns that into the row to scroll to, so a heading in
the fifth item of a list lands on that item, not on the top of the list.
Deeper nesting is drawn inside that row. A link to another file's anchor
(`other.md#inside`) goes through the same lookup once the tab is open.
Footnote definitions are found the same way, and separately from headings,
so `[^why]` and a `# Why` heading never shadow each other. The path and the anchor are percent-decoded separately, so
`a%23b.md` is a file named `a#b.md`. Only `://` and `mailto:` count as
external; a query string (`b.md?x=1`) stays part of the file name.

## Windows integration

Windows uses GPUI's Direct3D 11 renderer and DirectWrite text. Single-instance
handoff uses a local named pipe scoped by the current token's SID, with an ACL
allowing only that user and rejecting remote clients. The client grants the
server permission to activate its window. Messages are length-prefixed UTF-16
paths (bounded to 16 MiB), preserving Unicode and unpaired surrogate units.
The client waits for a server acknowledgement before closing the pipe, so
requests arriving during first-window startup cannot disconnect too early.
`--new` skips IPC. Pipe handles are released by the OS at exit.

Unix file URLs use the existing URL library to percent-encode names. Windows
opens non-Markdown local files through ShellExecute with native UTF-16 paths,
simplifying ordinary `\\?\` verbatim prefixes and converting `/` to `\` while
preserving drive, UNC and non-simplifiable verbatim paths without URL conversion. Segoe UI and Consolas are font fallbacks;
font environment overrides remain available. The optimized Windows executable
uses the GUI subsystem so opening files does not create a console window.

Windows initial client dimensions are capped to the display with room for the
native frame and taskbar, preserving the preferred 920×1040 size on larger
monitors and the 320×240 minimum. This avoids centering an oversized window
with an inaccessible title bar on small desktops.

## macOS integration

GPUI uses Metal and native macOS text rendering. `platform/mac.rs` registers
LaunchServices file-open events and Dock reopen events before the application
runs, queueing them on the same foreground channel as IPC. File URLs are
decoded with the existing URL library. Event delivery (`deliver_paths`)
reuses the current window; if it was closed, it creates the same Viewer
again, skipping directories as `Viewer::open_paths` does. On macOS it also
calls `cx.activate(true)`, because raising a window doesn't bring the app in
front of the Terminal or Finder that sent the paths (gated to macOS and tests
so Linux doesn't log unimplemented activation). Closing the last window keeps
the macOS app running; Quit exits and cleans up its Unix socket.
`File → Open…` and `Cmd+O` keep working then: `serve_paths` registers a single
app-level `Open` handler, which keeps the menu item enabled, picks the starting
directory from the tracked viewer if open (else the working directory), drops
empty or directory-only results, and feeds chosen files into the same channel
so the one tracked window handle is reused—or recreated even if the window was
closed while the dialog was up.
Event-registration hooks delegate to GPUI and let headless tests
exercise event delivery. Shared `viewer_window_options` preserves the native
window contract across initial opens and reopens. Command shortcuts and native
menus supplement the shared Control bindings.
Helvetica Neue and Menlo are available as native font fallbacks.

```mermaid
flowchart LR
    finder["Finder: file URLs"] --> events["Decode paths and queue event"]
    dock["Dock: reopen"] --> events
    menu["File → Open… / Cmd+O"] --> dialog["Open dialog"]
    dialog -->|chosen files| events
    events --> foreground["Foreground event handler"]
    foreground --> exists{"Window exists?"}
    exists -->|yes| reuse["Open tabs"]
    exists -->|no| recreate["Create Viewer with requested files"]
    reuse --> activate["Activate the app"]
    recreate --> activate
```


## Editing a tab

Both Preview and Source accept edits. Opening or scrolling a file in Preview
keeps the source buffer unallocated. A click, text input or switching to
Source loads UTF-8 on demand. New drafts start in Preview with a caret. Each editor keeps the saved text for exact conflict
checks and a mutable string indexed by line starts. An edit shifts the
following byte offsets and records the changed range. History retains up
to 4096 changes or 8 MiB of text, plus room for one oversized change.
Only visible lines are shaped. GPUI input ranges use UTF-16 and the
buffer uses UTF-8 byte positions.

When editing in Preview, the active row keeps inline source ranges from
`markdown::edit_spans`. Moving the caret reuses these ranges. Text changes
refresh the active row's ranges. The caret and selection use UTF-8 source
offsets even where the display hides syntax. The two selection endpoints
map back to rendered positions when a selection spans multiple rows.
The list still draws only the visible rows.

When deleting all text in an outer table cell, the editor adds any missing
outer pipe in the same undo step. Vim Visual and Ex deletions use the same
cell operation when the selection exactly covers the cell. Row deletion and grid reordering use
`fit_header` to match the separator width. Extra values are joined with
escaped pipes so the promoted header retains their text. `DisplayText::cell`
maps escaped pipes (`\|`) onto the backslash byte (matching `<br>`) so clicks
and word motions never split `\` from `|`, and cell word selections and
deletions balance inline formatting markers instead of leaving orphaned
delimiters or truncated link URLs. Multiline cells consult `Live::vertical`
before switching rows on `Up`/`Down`, and `Shift+Click` / boundary
`Shift+Arrow` stay in cell text mode when no adjacent cell is selected.

`commands::quote_prefix` finds consecutive quote markers and preserves
their original spacing. The input handler uses this prefix before applying
list continuation rules for space or tab delimiters, and checks `markdown::fence_depth` in both Source and
Preview so `Enter` and `Tab` inside nested fenced code blocks preserve code
indentation instead of continuing lists. An empty quote steps back one level
and inserts a separator in the same undo step. Task checkboxes and their hit
targets scale with the document zoom factor, and active-row checkbox clicks
match `live_row()`'s visibility (first visual line of an unquoted single-line
task item with the caret past the marker). The inline renderer uses the same
prefix to map preview clicks and selections back to the source.

Outdent uses the nearest less-indented list marker in the same quote.
Emphasis excludes surrounding whitespace and toggles each selected line
in one buffer edit. An enclosing emphasis pair is removed as a unit before
considering individual lines. Vim sorting excludes the caret position after a final newline.

Word motions that cross a hidden delimiter restart before the opening line
or after the closing line. The search uses the boundary of the active chunk
so blank lines in the code do not change which fence it crosses.
For fenced code, `viewer/code.rs` maps each preview chunk to the source
lines inside the fences. `Buffer::virtual_line` records a missing line
between adjacent fences or after a closing fence or table at EOF. Vim keeps
the virtual caret at EOF. For a table, Up targets the last physical row
because there is no closing fence to skip. The first insertion creates the
line in the same undo step. Wrapping uses the post-edit caret to account for
the inserted LF or CRLF. Moving the caret leaves the source
untouched. The last edit records whether it touched a line break so the
viewer can rebuild chunk boundaries when needed. For inline edits the viewer
checks the changed lines for possible closing fences. A candidate triggers
a Markdown reparse, which decides whether the fence matches. The active
chunk can temporarily include the closing line to preserve the source caret.

Returning to Preview reparses a changed buffer once. File polling skips Source, focused preview blocks,
untitled drafts and unsaved changes. A save dialog follows the original
tab ID even when the user switches tabs. A successful save updates the
saved revision and file timestamp. Save As uses a no-clobber rename.
Each dirty tab records whether the prompt came from closing a tab, closing
the window or quitting. Discard and successful saves resume that request,
checking for another dirty tab before closing the window or quitting.
Cancel clears the request. A failed save leaves the prompt open.
Close requests dismiss Settings and the document context menu before
showing a prompt. Tab changes and explicit reloads also clear the menu.


### Keeping the passage visible

The parser records source byte offsets in `Document::starts` and
`Document::children` as it builds the block tree. The offsets include the
BOM and front matter even though those are hidden in Preview. Lists, table
bodies and multi-block quotes have child offsets. Code chunks use their
line counts. This keeps the source buffer lazy.

When switching to Source, `position.rs` maps the top visible preview row to
a source line. When switching to Preview, it searches the updated rows for
the editor's top line and applies the fractional offset after GPUI measures
the row. Within a multiline block this is an estimate. The beginning and end
stay pinned. Each tab remembers the corresponding positions so toggling
without moving preserves the exact scroll offset and source selection.

## Image path completion

Typing or deleting inside `![alt](…)` in a saved document starts a completion
session. Preview skips active code rows. In both views a background task
checks the opening parenthesis against the current Markdown buffer, including
closing backticks after the caret. Inside inline code or a code block it skips
the directory scan so Tab and Enter retain their usual behavior. Otherwise
the task reads and sorts all regular files and folders once, regardless of extension. Typing and backspacing
filter the same listing in memory,
including when the prefix changes before the scan returns.

The popup and keyboard use the same caret bounds as IME input. Arrow keys
move the selection. Tab or Enter replaces the path component on both sides
of the caret in one undoable edit. Selecting a folder starts a new lookup.
Escape, scrolling, switching views or changing tabs drops the session and
cancels delivery of any pending results. In Vim Insert mode, Escape also returns to Normal.
