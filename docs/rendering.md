# Rendering pipeline

How a `.md` file becomes pixels, and how to change or extend that.

## Overview

```mermaid
flowchart LR
    F["file bytes"] -->|"viewer::load<br/>(any thread)"| P["pulldown-cmark events"]
    P -->|"markdown::parse_editor preserves breaks and separates dash rules"| D["Document<br/>Vec of Block"]
    D -->|"rows::Rows"| L["gpui::list<br/>(ListState)"]
    L -->|"only visible rows:<br/>render::render_row(ix)"| E["GPUI elements<br/>div / StyledText / img"]
    L -->|"Click or type in Preview"| A["LiveRow: editable StyledText and caret"]
    B["Focused Markdown source"] -->|"markdown::edit_spans"| S["Inline source ranges"]
    S -->|"DisplayText hides inactive markers"| A
    B -->|"Quote prefix positions"| Q["Quote bars and active markers"]
    Q --> A
    B -->|"markdown::table_cells"| T["Active table cell"]
    T --> A
    T -->|Drag or Shift selection| G["Grid: anchor, head and optional drag"]
    G -->|GridPaint on visible rows| E
    G -->|Move, paste, format or clear| B
    A -->|"Replace just one cell"| E
    B -->|"Fenced code body"| C["DisplayText::code and syntax tokens"]
    C -->|Possible fence or edit to active closing line| P
    C --> A
    A -->|"Code"| K["Shared code frame"]
    E -->|"Code"| K
    K --> GPU
    A --> GPU
    E -->|"HTTP(S) images including AVIF, async + cached"| H["http.rs → GPUI image loader"]
    E -->|"layout + paint"| GPU["GPU frame"]
```

Preview parses **once per load** and draws only visible rows. The editor
keeps soft breaks as line breaks. Other users of `markdown::parse` keep
the usual space for a soft break.

In Preview, the parser converts a Setext level-two heading with an underline
of three or more dashes into a paragraph and a separate rule. The paragraph
keeps its inline formatting and the rule starts at the first dash in the
source. The standard `markdown::parse` path keeps CommonMark headings.
When the rule has focus the caret overlay draws a line after the editable
markers. Leaving the row shows the full-width divider.

Top-level tables keep their virtual rows while editing. The renderer sizes
the grid using the header and up to 16 body rows. Drawing, clicks and drag
selection share the same zoom-adjusted column widths. Only the active cell
receives the editor overlay. On demand, `markdown::table_cells` returns
the source ranges between unescaped pipes, excluding padding. The header
and body share a column count. Navigation skips the alignment line.
`DisplayText::cell` maps line breaks and escaped pipes to display positions.
Tab and Enter select the destination contents. Shift+Enter stores `<br>`.
The **+** controls append a row or column. The cell menu changes rows,
columns and alignment in one undo step.

A drag across cells or Shift+click starts a rectangle. Shift+Arrow extends
it at cell boundaries. The live cell holds the two corners, so the selection
stays local to the tab. While the grid has focus, visible rows draw their
part of the selection instead of a text caret. The handles above the header
and left of each row select a column or row. Dragging shows the insertion
boundary. Release commits the move and selects the moved cells. Esc cancels
a drag. The separator stays below the header during row moves and follows
the corresponding columns during column moves.

Copy serializes a rectangle as Markdown with its first row as the header.
Paste accepts Markdown tables or tab-separated values, growing the table
from the top left of the selection. Quoted spreadsheet fields retain tabs
and encode embedded line breaks as `<br>`. Typing and pasting both pad a
trailing backslash before a compact cell separator. Cut, Delete, bold, italic, paste and
reorder each use one buffer edit. Undo restores the original source bytes.

For prose, `viewer/live.rs` replaces one row with wrapped Markdown.
A single soft break stays in the paragraph. When the caret moves to a blank
separator, the list draws the preceding block and the editable space below
it together. This preserves heading styles when pressing Enter.
It uses the same list, scroll physics, buffer, history and input handler as
the existing views. Empty documents get one temporary row. The active range
excludes trailing blank separators unless the caret moves into one.
`Live::translate` adjusts later source offsets by the change in byte length
so a click can target the next row before the document is parsed again.
Leaving a changed row, starting text on a new line or pressing Esc
refreshes the parsed document. Ordinary typing refreshes the inline formatting of the active text.

`DisplayText` hides delimiters outside the caret or selection and merges
overlapping hidden ranges. Cumulative removed byte counts translate source
positions into layout positions. Mouse hits follow the reverse mapping.
The same mapping positions IME input, the caret and selection backgrounds.
Fenced code uses the same `render::code_frame`, monospaced runs, language
label and horizontal scrolling as static code. The active chunk refreshes
its syntax colors on edits. Its only hidden bytes are part of CRLF line
endings. No list markers or emphasis are interpreted inside the body.
A newly typed closing fence remains visible on its own line while the caret
is there. The list renders the following Markdown immediately. Editing
the delimiter checks the boundary again, including on undo and redo.

Plain block quotes use an accent bar per nesting level. The active row
keeps the marker widths for hit testing and fades out the markers on
unfocused lines. The caret overlay paints each bar through the final
wrapped line. On the focused line the outer bar remains and the markers
are visible. For static quote hits, `DisplayText` removes each line’s
prefix before mapping the visible text back to source bytes.

Ordinary list markers and task checkboxes keep their position while the
item is edited. Moving into the prefix exposes its underlying Markdown.

## 1. Parsing (`crates/mdview-core/src/markdown.rs`)

`parse()` collects every pulldown-cmark event into a `Vec` and walks it with a
small recursive-descent parser (`struct P`):

- `blocks()` reads block-level events until the matching `End`. Inline events
  that show up at block level become an implicit paragraph. That happens in
  "tight" list items, which pulldown-cmark emits without a `Paragraph` tag.
- `inlines()` reads inline events and flattens them into one `RichText`. It
  tracks bold, italic and strikethrough with nesting counters, plus the current
  link. Each piece of text is appended as a span with the current style;
  `RichText::push` merges it with the previous span when the style matches.
  The result is non-overlapping spans that cover the whole text.
- Task-list markers are lifted onto `ListItem::checked`. That works for tight
  items (`Item, TaskListMarker`) and loose items
  (`Item, Paragraph, TaskListMarker`).
- A paragraph made only of images (and whitespace) becomes `Block::Images`.
  Any other visible content, such as text, a text link or a footnote
  reference, keeps it a paragraph, so nothing is dropped. There, an image
  appears inline as `[alt]` and links to the image. An image inside a link
  (`[![CI](badge.svg)](https://ci.example.com)`) still counts as an image, and
  keeps the link's destination in `Image::link`.
- A footnote reference (`[^note]`) appears as `[note]` and gets its own
  `Link::Footnote(label)` entry in `RichText::links`, even inside another
  link (whose text carries on with the outer URL after it). URLs are
  `Link::Url`, so a footnote can't be mistaken for a `#heading` anchor.
  pulldown-cmark only emits references that have a definition; any other
  `[^label]` stays text.
- HTML blocks and front matter (YAML `---` or TOML `+++`) are skipped.
- Fenced code blocks are highlighted here, once, by `highlight::highlight`
  (see [Syntax highlighting](#syntax-highlighting)).
- Inline math (`$…$`) is converted to Unicode text by `latex::to_unicode`
  and pushed into the `RichText`, with variables in italics. Display math
  (`$$…$$`) splits its paragraph: the text before and after become
  paragraphs, and the formula becomes a `Block::Math`. Bold, italic,
  strikethrough and a link that are open across the formula carry on after
  it (`struct Open`), so in `**a $$x$$ b**` the `b` is still bold, and the
  link is registered again in the next `RichText`'s own `links`. Link
  entries that no span uses are dropped. A ```` ```math ````
  code block becomes a `Block::Math` too. See [Math](#math).
- A ```` ```mermaid ```` code block becomes a `Block::Mermaid`. See
  [Mermaid diagrams](#mermaid-diagrams).

Enabled extensions: tables, strikethrough, task lists, footnotes, GFM alerts
(`> [!NOTE]` and friends), metadata blocks, and math (`$…$` / `$$…$$`, with
GitHub's rules, so `$5 and $10` stays text).

## 2. Virtualization (`src/rows.rs`, `src/viewer.rs`)

Each `Tab` builds a `rows::Rows` projection from `Document::blocks` and owns a
`gpui::ListState` created with `ListState::new(rows.len(), ListAlignment::Top, px(800.))`:

- **Large top-level blocks are split across list rows** so virtualization stays
  effective on huge files:
  - `Block::Table` becomes one header row plus one row per body row.
  - `Block::List` becomes one row per top-level list item.
  - `Block::Code` with more than 64 lines is sliced into 64-line chunks, with
    syntax highlights clamped and shifted to each chunk's byte range. All chunks
    of the same code block share a horizontal `ScrollHandle` and a monotonic
    maximum width (seeded from candidate widest lines and grown from each
    chunk's actual shaped width) so horizontal scrolling stays in sync across
    chunk boundaries. A chunk laid out before a wider one appears keeps the
    older width for that frame; the next frame uses the grown width. Only a
    horizontal scroll made in that same frame stops short.
  - `Block::Quote` with multiple child blocks becomes an optional callout title
    row plus one row per child block, keeping a continuous left border.
  - All other top-level blocks stay a single row.
- `Rows` keeps a `block_start` index so `#anchor` jumps resolve to the
  heading's list row in O(1). `links::heading_place` finds the heading at any
  nesting depth and says which list item or quote child holds it;
  `Rows::row_for_place` maps that to the item's or child's own row.
- The list measures rows lazily and caches their heights. `800px` of overdraw
  keeps rows just outside the viewport ready, so scrolling stays smooth.
- Unmeasured rows count as 0 px, so a pixel scroll that crosses them skips
  them. `Bottom` (`G`/`End`) therefore scrolls past the last row and lets
  GPUI fill the viewport upward with the rows' real heights
  (`Tab::scroll_to_end`), instead of `scroll_to_reveal_item`.
- Pixel scrolls only cross measured rows. `Tab::room` is how far the list
  can scroll each way from the scroll top before an unmeasured row: the run
  of measured rows around it (`scroll::measured_run`), keeping the viewport
  inside them going down. That holds wherever the measured rows are: after
  visiting the top and jumping to `Bottom`, the rows in between stay
  unmeasured, and a scroll up stops at that gap until the next frame has
  measured its overdraw above. While the row at the scroll top has no height
  at all (`Tab::unmeasured`: right after a reload, a width change or a jump
  to rows no frame has laid out yet), nothing scrolls by pixels until the
  next frame.
- Key scrolls (arrows, `j`/`k`, PageUp/PageDown, Space) go through
  `Tab::scroll_keys`: as far as `Tab::room` allows at once, and the rest
  (`Tab::scroll_rest`, either way) at the start of each later frame
  (`Tab::continue_scroll`), each crossing only rows the frame before
  measured. Within measured rows a page goes in one step; right after
  opening, a reload, a resize or a jump, it waits for the first layout, and
  a page longer than the measured rows (a tall window, or keys repeating
  faster than frames) takes a frame per `LIST_OVERDRAW` or so. Keys pressed
  before the rest is done add to it. What would go past the top or bottom
  of the document is dropped, and any other scroll, jump or reload drops
  the rest.
- Source and Preview send vertical wheel and touchpad events through
  `Viewer::wheel` to the same `scroll::Motion`. Preview uses
  `List::without_scroll_wheel`. Edit handles horizontal movement directly.
  `Tab::motion_room` uses the measured preview rows or the source viewport
  and fixed line height to limit each step.
  - Vertical wheel events (`ScrollDelta::Lines`) move 32 px per reported
    line. A three-line notch moves 96 px. `Motion::wheel` queues a quarter
    of the remaining distance for the first frame and eases out the rest
    over 90 ms with a cubic curve. This gives immediate feedback even when
    another notch arrives just before each frame. The measured-row limit
    applies to both parts. Steps add up toward one destination, so a step
    down and one up return exactly to the start away from edges. What's
    left of a glide is first limited to the room to the edges
    (`Tab::limit_motion`), so an unreachable destination past an edge can't
    absorb a step back. That includes the rest a capped frame carried over,
    also once the glide's time is up; what's kept of the glide is scaled
    down, so it never turns back, and `Motion::direction` is the way of what's
    left, not of where the glide started.
  - A touchpad (`ScrollDelta::Pixels`) scrolls 1:1, within the measured
    rows like GPUI's own handler (`Tab::scroll_measured`). A sideways delta (a
    code block's) leaves a wheel glide or a key scroll's rest going. When the fingers lift
    (`TouchPhase::Ended`, which the GPUI fork sends on Wayland's `axis_stop`),
    the speed of the last 100 ms flings on, slowing down exponentially
    (τ = 350 ms). macOS sends its own momentum events, so there's no fling
    there.
  - `Tab::advance_motion` scrolls each frame's part at the start of the frame
    and asks for the next frame while motion goes on. It stops at the top or
    bottom, on a click in the document, on any key scroll or jump, on a
    reload, on typing or moving the caret, and when switching modes or tabs. A frame moves at most
    `LIST_OVERDRAW - 40` px either way (the last frame measured that far past
    both edges), and never past the measured rows around the scroll top; the
    rest waits for the next frame. "At the top or bottom" means no room left
    that way, with only measured rows up to the document's edge
    (`scroll::Room::at_edge`).
- The scrollbar (`Viewer::render_scrollbar`) is an overlay at the right edge,
  shown when the document doesn't fit in either Preview or Source mode. In
  Preview, GPUI only knows the heights of measured rows, so `Tab::extent`
  counts each unmeasured row as the average measured one
  (`ListState::measured_before`, added in the fork), and dragging the thumb
  freezes that estimate for the drag and jumps to the row at the matching
  position (`scroll::locate`). In Source mode, `Tab::extent`,
  `Tab::viewport_bounds`, `Tab::scroll_to_estimate`, `Tab::scroll_to_top`, and
  `Tab::scroll_to_end` delegate to `Editor` (where fixed line heights give
  exact content height and vertical scroll bounds, and `source_view` ignores
  drag-selection while a thumb drag is active). At either end of the track
  (within 0.5 px, `scroll::thumb_end`) it goes to the top or the end of the
  document instead, like `Top` and `End` (`Tab::scroll_to_top`,
  `Tab::scroll_to_end`): in Preview, the estimate falls short when the last
  rows are taller than the average, and would leave them offscreen. A drag ends
  if its tab stops being the active one, even if it comes back. A track click
  uses `Motion::page` to glide one page over 150 ms.
- When a file is reloaded, `Tab::replace` remaps the top visible row
  (`Rows::remap_row`) before calling `ListState::reset`, so the reader stays
  on the block they were reading:
  - The row's top-level block is found in the new document by content, not
    by index (`rows::find_moved`), so blocks inserted or deleted above it
    don't move the reader to another section. It's linear: the unchanged
    prefix and suffix are compared, and only the blocks between them are
    hashed (`Block` derives `Hash` and `Eq`). There, blocks that occur once
    in both versions are anchors. A repeated block (`### Added` in every
    release of a changelog) is looked for between the nearest anchors around
    it, nearest to where it would be. A block that isn't found there was
    edited, and the row stays on what stands in its place; one with nothing
    left between the anchors was removed, and the row moves to what followed.

    ```mermaid
    flowchart TD
        A["old block ix"] --> B{"in the common<br/>prefix or suffix?"}
        B -->|yes| S["same block, shifted"]
        B -->|no| C{"unique in both<br/>changed parts?"}
        C -->|yes| S
        C -->|no| D["window between the nearest<br/>anchors before and after"]
        D --> E{"a copy in the window?"}
        E -->|yes| S2["the copy nearest the guess"]
        E -->|no, window not empty| ED["edited: the block at the guess"]
        E -->|no, window empty| R["removed: what followed it"]
    ```

  - Inside a table, list or multi-block quote that was edited, the same
    matching runs over its body rows, items or child blocks, so a list item
    added above keeps the reader on the same item. Code chunks keep their
    index.
  - `offset_in_item` is reset to 0 when the row was removed, clamped (the
    block has fewer rows), changed kind, or is a code chunk that lost lines.
    Otherwise it's kept, also for an edited block: fixing a typo in a tall
    paragraph leaves the reader where they were. Whether a kept offset still
    fits is only known once the row is laid out, so the GPUI fork's list
    checks it then: an offset at or past the end of the scroll-top row
    starts the row at the top of the viewport instead of drawing it above
    (a paragraph cut from 50 lines to one stays in view).

## 3. Elements (`src/render.rs`)

`render_row(doc, row, ix, rcx)` wraps each row in a centered column, at most
`CONTENT_MAX_WIDTH` (880 px) wide, applying block or inter-item bottom spacing
only where the row needs it. `render_block` handles whole blocks and nested
children. Everything it needs comes from `RenderCx`, which is cheap to clone:

| Field | Purpose |
| --- | --- |
| `theme` | Colors for the current light or dark appearance |
| `ui_font`, `mono_font` | Font families picked at startup (`pick_fonts` in `main.rs`) |
| `base_dir` | The document's folder, used to resolve relative links and images |
| `viewer` | `WeakEntity<Viewer>`, so clicking a link can open tabs or scroll |
| `code_scroll` | The tab's `CodeScrollMap`: one shared `ScrollHandle` and width per split code block |
| `shown` | The tab's `graphics::ShownMap`: the last image of each math and diagram block, kept on screen while an edited one renders |
| `selection` | The tab's `Selection`, when it covers any text, so the selected part of each text is highlighted |
| `hits` | The tab's `render::Hits`: every text drawn this frame, for finding the one under the mouse |
| `copied_code` | `Option<Key>` of the code block currently showing the 1-second copied check icon in this tab |

### Text with inline styles

GPUI's `HighlightStyle` can't change the font family, and inline code needs
the monospace font. So `rich_text()` builds explicit `TextRun`s instead (each
run has its own `Font`, color, background, underline and strikethrough), then
calls `StyledText::with_runs`. If the text contains links, it's wrapped in
`InteractiveText` with one clickable range per link span. A click goes to
`render::follow_link`: a `Link::Url` is routed by `open_link` (see
[Links](architecture.md#links)), a `Link::Footnote` calls
`Viewer::scroll_to_footnote`.

`InteractiveText` needs an `ElementId` that's unique within the row.
`IdGen(ix * 100_000)` generates them: row `ix` gets ids starting at
`ix * 100_000 + 1` (a wrapping multiply, since split blocks can make a
document have many rows). Code blocks also take ids from it, because horizontal
scrolling needs one.

### Text selection

Every heading, paragraph, table cell and code block is selectable, across
rows. A position (`selection::Pos`) is a byte offset into one text, named by
its `selection::Key`: the path of indexes from the top-level block down to
it (a list item, quote or footnote child adds its index, a table cell adds
the table row and cell). Keys compare in reading order, so a `Selection`
covers everything between its two ends, including rows that aren't drawn.
A code block split into chunks keeps one key, and offsets count from the
start of its code. Images, diagrams, display math, list markers and callout
titles aren't text.

```mermaid
flowchart LR
    R["render_row: builds each text's Key<br/>(Cx::path)"] --> S["selectable(): highlight runs<br/>in the Selection"]
    S --> E["Selectable element: prepaint pushes<br/>TextHit {key, base, text, layout}"]
    E --> H["Tab::hits (this frame)"]
    M["mouse down / move"] --> T["viewer::text_at: selection::pick<br/>+ TextLayout::index_for_position"]
    H --> T
    T --> P["Pos"] --> SEL["Tab::selection"]
    SEL -->|Ctrl+C| C["selection::copy_text(doc)"]
```

- **Drawing.** `render.rs` builds each text's key while it walks the row
  (`Cx::path`, `Cx::at`), and `selectable()` splits the text's runs where the
  selection starts and ends and gives the selected runs the theme's
  `selection` background (`highlight_runs`). Inline code loses its own
  background while selected.
- **Hit-testing.** Each text is wrapped in a `Selectable` element. Once
  prepainted, it adds a `TextHit` (key, offset of the chunk, text and its
  `TextLayout`) to the tab's `Hits`, which the viewer clears before each
  frame, and sets an I-beam cursor (a link's hand wins over it). Rows the
  list only measures are never prepainted, so they don't register.
  `viewer::text_at` keeps the mouse inside the document's viewport, then
  `selection::pick` chooses the text: the one level with the point (the
  nearest sideways, for table cells), else the end of the one above the
  gap, else the start of the first. GPUI's `index_for_position` gives the
  character under the point; `closest_index` moves to the boundary after it
  past the character's middle. Alignment isn't taken into account, so in a
  centered or right-aligned table cell the position can be off.
- **Mouse.** A left click starts a selection, Shift+click extends it, a
  double click selects a word and a triple click a line (`word_at`,
  `line_at`). While the button is down, a window-level listener follows the
  mouse even outside the window (`track_selection`, like the scrollbar
  thumb). A drag doesn't scroll the document by itself.
- **Links.** A link's click handler does nothing while text is selected, so
  dragging across a link doesn't follow it. A plain click leaves an empty
  selection, so the link works.
- **Copying.** `selection::copy_text` reads the document, not the screen:
  `selection::pieces` lists every text in reading order, and the selected
  parts are joined by what separates them (a tab between table cells, a
  newline between table rows and list items, a blank line between other
  blocks), taken from the innermost container both texts share. A reload
  clears the selection, since its keys may point elsewhere.

### Syntax highlighting

`crates/mdview-core/src/highlight.rs` is a set of small hand-written lexers, not a grammar
engine: a generic lexer configured per language (keywords, types, comment and
string syntax, and a few flags such as "capitalized words are types"), plus
line-based lexers for shell sessions, diffs, HTML/XML and YAML/TOML/INI. It
returns sorted `Highlight { range, tok }` spans, which `render::code_runs`
turns into `TextRun`s colored by `Theme::token`.

It runs inside `markdown::parse`, so code is already colored in the first frame
and nothing is loaded at startup. Lexing takes microseconds per block. That's
why it doesn't use `syntect` (loading its syntax set takes tens of
milliseconds) or tree-sitter (large grammars, slow to build).

To support a new language, add a `Lang` to `lang_def` (or an alias to an
existing one) and a test in `highlight::tests`. Unknown languages are shown
uncolored.

### Markdown images

Standalone local images resolve relative to the document folder, without a
`#fragment` or `?query` (so `logo.png#gh-dark-mode-only` loads `logo.png`,
while an escaped `a%23b.png` loads `a#b.png`). URI schemes are matched
case-insensitively (`HTTPS://`, `DATA:`). HTTP(S)
images use GPUI's asynchronous image loader and asset cache. `http.rs` adapts
GPUI's existing reqwest dependency, with TLS verification, redirects (up to
10 hops), and a 30-second timeout. Client creation and downloads run on smol's
blocking pool only when requested; startup never waits for the network.
Images scale down to fit the column and show alt text on failure. Animated
GIFs and WebPs play: GPUI only keeps an image's current frame for an `img`
with an `ElementId`, so each image gets one from the row's `IdGen`. A linked
image (`Image::link`, such as a CI badge) is clickable and follows its link
through `open_link`, like a text link. Other URI schemes remain links: to the
link around them if there is one, or else to the image's own URL. Images mixed
into a text paragraph remain alt-text links.

GPUI caches images by path for the whole app, failed loads included, so a
reload removes local ones from that cache (`forget_images` in `viewer.rs`,
over every image of the old and new document, found by
`render::local_images` in lists, quotes and footnotes too) and frees their
GPU textures; the next frame reads them from disk again:

- `Ctrl+R` / `F5` forgets every local image of the document, so a missing
  image that was created since, or one replaced at the same path, shows up.
- Live reload compares each local image's on-disk state (existence, mtime, and
  byte length) against what the tab saw on its previous load, forgetting only
  images that changed, appeared, or disappeared so unchanged images don't blink
  on every save. An image replaced in place with identical mtime and byte length
  still needs `Ctrl+R`.

Remote images stay cached.

### Math

Inline and display math are handled differently, because GPUI lays out a
paragraph as a single run of text and can't put an image inside it.

- **Inline** `$…$` is turned into text while parsing (`crates/mdview-core/src/latex.rs`): Greek
  letters and symbols become Unicode characters, `x^2` becomes `x²` (or
  `x^(…)` when there's no superscript character), `\frac{a}{b}` becomes
  `a/b`, `\mathbb{R}` becomes `ℝ`, and variables are italic. It isn't a
  typesetter, but common inline math reads well and wraps with the text.
- **Display** `$$…$$` and ```` ```math ```` blocks are typeset for real by
  RaTeX, a Rust port of KaTeX that embeds the KaTeX fonts, so formulas look
  like they do on GitHub. Glyphs are emitted as SVG paths, so no font lookup
  is needed. See [Images rendered in the background](#images-rendered-in-the-background).

### Mermaid diagrams

```` ```mermaid ```` blocks are laid out and drawn to SVG by
[merman](https://github.com/Latias94/merman), a headless Rust implementation
of Mermaid that aims for parity with mermaid.js (Zed uses it too). All
diagram families are enabled except the ELK layout engine.

- **Theme.** Mermaid's `base` theme, with colors taken from `Theme`
  (`mermaid_config`), including alternating attribute row backgrounds
  in entity-relationship diagrams.
- **Fonts.** Labels use the UI font. merman measures them with that very font
  (its `native-fonts` feature, fed with the UI font's regular and bold faces);
  with its built-in metrics, which assume "trebuchet ms", wider fonts would
  overflow their boxes. The system font database for resvg is loaded once, on
  a background thread, the first time a diagram is drawn (~10–15 ms), with
  `sans-serif` mapped to the UI font. Missing characters (say `→` in Noto
  Sans) fall back to a proportional font (`fallback_font`), not to whatever
  face comes first. A face of the label's style is preferred, and when only a
  mismatched-style face has the character (as with most symbol, emoji and CJK
  fonts), a gap-filling face that does not cover Latin letters is preferred
  ahead of full upright fonts so usvg keeps the italic base face for the rest
  of the label.
- **Flowchart subgraphs.** Merman reserves 8 px above the title and 22 px
  below it. Before rasterization, `align_flowchart_titles` moves each title
  toward the left edge with up to 12 px of inset. When the measured label
  is available, it paints the title over the local edges using the subgraph’s
  fill color, falling back to the theme background for unstyled groups.
- **Size.** At 100% zoom, diagrams are centered and fit the column width.

### Images rendered in the background

Display math and diagrams go through the same pipeline in
`src/graphics.rs`:

```mermaid
sequenceDiagram
    participant R as render_block (main thread)
    participant C as graphics Cache (GPUI Global)
    participant BG as background executor
    R->>C: element(kind, source, scale adjusted for document zoom)
    alt cached
        C-->>R: image + size (remembered in the tab's Shown)
    else not rendered yet
        C->>C: slot = Pending
        C-)BG: RaTeX or merman → SVG → fit raster to column → resvg → BGRA pixels
        C-->>R: the block's previous image if still cached, else a placeholder
        Note over BG: Align titles and match subgraph fills before rasterizing
        BG-->>C: finish(): store image, evict LRU over 128 MB
        C->>R: notify Viewer → next frame shows the image
    end
```

Display math and Mermaid diagrams scale with the document zoom after
fitting the column. Wide graphics scroll horizontally with Shift+wheel.
The cache uses the window scale multiplied by the zoom above
100% for sharper images. Each side is capped at 4096 device pixels. Width
is also bounded by the maximum column width (880 logical pixels) times
that scale. Layout retains the same logical size and aspect ratio, including
rounding at the original scale. Narrowing a window or zooming below 100%
reuses the bitmap. For example, an 8192 × 4096 SVG at 1× needs an 880 × 440
bitmap (1.48 MiB) in place of a 4096 × 2048 bitmap (32 MiB).

The first Mermaid worker builds the font database and UI font metrics while
holding the font cache lock. Other workers share the result and can lay out
diagrams in parallel. The database and metrics are released once no
Mermaid jobs remain pending, then freed allocator pages are trimmed back to
the OS on Linux/glibc.

The cache key is the kind, the source, light/dark, the scale factor, and
(for Mermaid) the UI font, so switching tabs or reloading an unchanged file
never re-renders. Old entries
are evicted (and their GPU textures dropped with `cx.drop_image`) once the
cached pixels exceed 128 MB, which matters when live-reloading a file while
editing it.

Editing a formula or diagram changes its key, so it renders again. Meanwhile
the block keeps showing its previous image, at its previous size, instead of
the placeholder, so a save doesn't flash or move the page:

- Each tab has a `graphics::Shown`: the key of the image each block showed
  last. A block is identified by its source `Arc<str>` (by address, holding
  the `Arc`), so nested blocks in quotes, lists and footnotes work the same.
- `Tab::replace` calls `Shown::carry_over` to hand those keys to the blocks
  of the new document: unchanged blocks (same kind and source) are matched in
  document order first — at both ends, then by longest common subsequence in
  between — and each remaining gap between unchanged blocks is paired one to
  one when both sides have as many (of the same kind). A block that was
  inserted, or that can't be told apart, starts with the placeholder.
- Only the key is kept, never the image: the cache stays the only owner of
  the pixels and textures, so memory stays within the 128 MB budget however
  often a file is reloaded, and closing a tab just drops its `Shown`. The
  previous image is shown only while it's still cached (it's marked as used,
  so it's the last to go). An evicted one is never drawn again, which would
  upload its texture again with nothing left to drop it.
- The previous image is kept when the scale factor changes (briefly blurry),
  but not when the theme changes: in the other theme's colors it could be
  unreadable.
- If the new source can't be rendered, the block shows the error and forgets
  its previous image, rather than keep showing what the source used to be.

If a formula or diagram can't be parsed, the block shows the error and the
source. The renderers are third-party code fed with arbitrary input, so
their panics are caught with `catch_unwind` (that's why the release profile
uses `panic = "unwind"`) and shown the same way.

### Typography

| Setting | Value |
| --- | --- |
| Base size / line height | 16 px / 1.6 |
| H1 … H6 | 2.0, 1.5, 1.25, 1.0, 0.875, 0.85 em. H1–H2 are bold with a bottom border; H3–H6 are semibold. |
| Code blocks | 13.5 px monospace, line height 1.5, no wrapping; scroll horizontally only with a horizontal wheel/swipe or `Shift`+wheel (`restrict_scroll_to_axis`), so a vertical wheel over them scrolls the page; hovering swaps the top-right language label for a one-click copy button (showing a check mark for 1 s after copying) |
| Content width | max 880 px, 32 px side padding |

### Fonts

`pick_fonts` selects from a short list of advertised families. On macOS,
Helvetica Neue follows Inter and IBM Plex Sans, ahead of Linux fallback names.
GPUI advertises some fallback names even when the family is not installed;
picking those on macOS can fall back to regular Helvetica and lose bold/italic
styles. Native macOS font priority avoids that fallback. Linux order is unchanged.

The remaining preference lists are:

- UI: `Inter`, `IBM Plex Sans`, `Noto Sans`, `Cantarell`, `DejaVu Sans`,
  `Liberation Sans`, `Segoe UI`, `Helvetica Neue`, `Helvetica` (with the macOS
  priority exception above)
- Monospace: `JetBrains Mono`, `Lilex`, `Fira Code`, `Noto Sans Mono`,
  `DejaVu Sans Mono`, `Liberation Mono`, `Consolas`, `Menlo`, `Monaco`

`MDVIEW_FONT` and `MDVIEW_MONO_FONT` override these. Don't ask fontconfig at
runtime (for example by running `fc-match`), because it costs startup time.

### Theme (`src/theme.rs`)

There are two hard-coded palettes, based on Zed's One Dark and One Light. The
`Viewer` subscribes to `observe_window_appearance`, so switching the system
between light and dark redraws the window right away in System mode.
Settings can override this with Light or Dark, including while previewing a draft.
Light links and all syntax tokens meet a minimum contrast ratio of 4.5:1
against their document or code backgrounds.

## How to add support for new syntax

Example: definition lists (`Options::ENABLE_DEFINITION_LIST`).

1. **Model.** Add a variant to `Block` in `markdown.rs`. Keep it plain data
   (`String`, `RichText`, `Vec<Block>`), with no GPUI types.
2. **Parser.** Enable the option in `parse()`. Handle the new `Tag` in
   `P::block()`, and the `TagEnd` if it's inline (`is_inline`).
3. **Test.** Extend `tests::parses_basic_document` or add a new test next to
   it. Run `cargo test`.
4. **Render.** Add an arm to `render_block` in `render.rs`. Use `rich_text()`
   for any text, so links and inline styles keep working.
5. **Look at it.** Add a sample to `examples/demo.md` and open it
   (`./target/release/mdview -n examples/demo.md`) in both light and dark mode.
6. **Docs.** Update the class diagram in [architecture.md](architecture.md) if
   `Block` changed.

## Known gaps

These are tracked in [roadmap.md](roadmap.md#rendering): raw
HTML and real typesetting for inline math.
