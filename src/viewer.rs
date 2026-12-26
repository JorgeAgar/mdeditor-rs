//! The single window: a tab bar plus the rendered document of the active tab.

mod buffer;
mod code;
mod commands;
mod completion;
mod editor;
mod export;
mod files;
mod inline;
mod live;
mod position;
mod settings;
mod table;
mod vim;
use editor::Editor;
pub use settings::Preferences;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, DispatchPhase, ExternalPaths, FocusHandle,
    Focusable, FontWeight, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions,
    Pixels, Point, Render, ScrollDelta, ScrollWheelEvent, SharedString, StatefulInteractiveElement,
    Styled, TextLayout, TouchPhase, Window, actions, anchored, canvas, deferred, div, list, point,
    prelude::FluentBuilder, px,
};

use crate::{
    graphics::ShownMap,
    links,
    markdown::{self, Block, Document},
    render::{self, CodeScrollMap, Hits, RenderCx, TextHit},
    rows::{Place, Rows},
    scroll::{self, Measured, Motion, Room, Thumb},
    selection::{self, Pos, Selection, Snap},
    tabs::Tabs,
    theme::Theme,
};

actions!(
    mdeditor,
    [
        Settings,
        ZoomIn,
        ZoomOut,
        ToggleEdit,
        Save,
        SaveAs,
        NewFile,
        Open,
        CloseTab,
        NextTab,
        PrevTab,
        Reload,
        Quit,
        ScrollUp,
        ScrollDown,
        PageUp,
        PageDown,
        Top,
        Bottom,
        CopySelection,
        SelectAll,
        Cancel
    ]
);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = mdeditor, no_json)]
struct SelectTab(usize);

// Preserve the pre-read stamp on both paths without a second stat.
pub type FileResult = Result<(Document, Option<SystemTime>), (String, Option<SystemTime>)>;
pub type Loaded = (PathBuf, FileResult);

/// Read + parse a file. Safe to call from any thread.
pub fn load(path: PathBuf) -> Loaded {
    // Stat before reading: if the file changes in between, the content is
    // newer than the mtime and the next live-reload poll reads it again.
    // The other order would pair the new mtime with the old content.
    let mtime = modified(&path);
    let bytes = std::fs::read(&path);
    (path, parse_file(bytes, mtime))
}

fn parse_file(bytes: std::io::Result<Vec<u8>>, mtime: Option<SystemTime>) -> FileResult {
    bytes
        .map(|bytes| {
            (
                markdown::parse_editor(&String::from_utf8_lossy(&bytes)),
                mtime,
            )
        })
        .map_err(|e| (e.to_string(), mtime))
}

/// The file's modification time, if it can be read.
fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Live reload: whether a file whose modification time is now `now` must be
/// read again. A file that disappeared (`None`) keeps its last content.
fn needs_reload(loaded: Option<SystemTime>, now: Option<SystemTime>) -> bool {
    now.is_some() && now != loaded
}

/// The paths mdview can show, normalized: every entry point skips
/// directories, so a folder never becomes an error tab.
pub fn openable(paths: Vec<PathBuf>) -> impl Iterator<Item = PathBuf> {
    paths
        .into_iter()
        .map(|p| normalize(&p))
        .filter(|p| !p.is_dir())
}

pub fn normalize(p: &Path) -> PathBuf {
    let path = std::fs::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        }
    });
    strip_verbatim(path)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if let Some(simplified) = simplify_windows_verbatim(&units) {
            return PathBuf::from(OsString::from_wide(&simplified));
        }
    }
    path
}

/// Simplifies a Windows verbatim path (`\\?\C:\...` or `\\?\UNC\server\share\...`)
/// to a standard Win32 path when doing so preserves its meaning and stays within
/// `MAX_PATH`. Keeping `\\?\` on `tab.base_dir` disables Win32 normalization for
/// joined Markdown relative paths (`sub/img.png`, `../doc.md`) and breaks
/// `ShellExecuteW`.
#[cfg(any(windows, test))]
pub(crate) fn simplify_windows_verbatim(units: &[u16]) -> Option<Vec<u16>> {
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let rest = units.strip_prefix(&VERBATIM)?;
    if rest.contains(&0) {
        return None;
    }
    let ascii_lower = |u: u16| {
        u8::try_from(u)
            .ok()
            .filter(u8::is_ascii)
            .map(|b| b.to_ascii_lowercase())
    };
    let (candidate, tail) = if rest.len() > 4
        && ascii_lower(rest[0]) == Some(b'u')
        && ascii_lower(rest[1]) == Some(b'n')
        && ascii_lower(rest[2]) == Some(b'c')
        && rest[3] == b'\\' as u16
    {
        let unc = &rest[4..];
        let slash = unc.iter().position(|&u| u == b'\\' as u16)?;
        let server = &unc[..slash];
        let after_server = &unc[slash + 1..];
        if server.is_empty()
            || server.contains(&(b'/' as u16))
            || matches!(server[0], x if x == b'?' as u16 || x == b'.' as u16)
            || after_server.is_empty()
            || after_server[0] == b'\\' as u16
        {
            return None;
        }
        let mut out = Vec::with_capacity(unc.len() + 2);
        out.extend_from_slice(&[b'\\' as u16, b'\\' as u16]);
        out.extend_from_slice(unc);
        (out, after_server)
    } else if rest.len() >= 3
        && u8::try_from(rest[0])
            .ok()
            .is_some_and(|b| b.is_ascii_alphabetic())
        && rest[1] == b':' as u16
        && rest[2] == b'\\' as u16
    {
        (rest.to_vec(), &rest[3..])
    } else {
        return None;
    };

    // Win32 MAX_PATH is 260 UTF-16 code units including the trailing NUL.
    if candidate.len() >= 260 {
        return None;
    }

    if !tail.is_empty() {
        let mut comps = tail.split(|&u| u == b'\\' as u16).peekable();
        while let Some(comp) = comps.next() {
            if comp.is_empty() {
                if comps.peek().is_some() {
                    return None;
                }
                continue;
            }
            if comp.contains(&(b'/' as u16))
                || matches!(*comp.last().unwrap(), x if x == b' ' as u16 || x == b'.' as u16)
                || is_reserved_windows_name(comp)
            {
                return None;
            }
        }
    }
    Some(candidate)
}

#[cfg(any(windows, test))]
fn is_reserved_windows_name(comp: &[u16]) -> bool {
    let stem = comp.split(|&u| u == b'.' as u16).next().unwrap_or(comp);
    let end = stem
        .iter()
        .rposition(|&u| u != b' ' as u16)
        .map_or(0, |i| i + 1);
    let stem = &stem[..end];
    if !(3..=4).contains(&stem.len()) {
        return false;
    }
    let mut buf = [0u8; 4];
    for (dst, &u) in buf.iter_mut().zip(stem) {
        let Ok(b) = u8::try_from(u) else {
            return false;
        };
        if !b.is_ascii() {
            return false;
        }
        *dst = b.to_ascii_lowercase();
    }
    matches!(&buf[..stem.len()], b"con" | b"prn" | b"aux" | b"nul")
        || (stem.len() == 4
            && matches!(&buf[..3], b"com" | b"lpt")
            && matches!(buf[3], b'1'..=b'9'))
}

/// Pixels measured above and below the viewport by `gpui::ListState`.
const LIST_OVERDRAW: f32 = 800.;

/// Largest step a frame of wheel glide or fling takes: inside the rows the
/// last frame measured past either edge (`LIST_OVERDRAW`, minus a margin).
const MEASURED_STEP: f32 = LIST_OVERDRAW - 40.;

/// Height of the tab bar, above the document.
const TAB_BAR_HEIGHT: f32 = 34.;

/// Width of the scrollbar's hit area at the right edge of the document.
const SCROLLBAR_WIDTH: f32 = 14.;

/// The first `end` rows of `list`, as far as they're measured.
fn measured(list: &ListState, end: usize) -> Measured {
    let m = list.measured_before(end);
    Measured {
        count: m.count,
        measured: m.measured_count,
        height: f32::from(m.measured_height),
    }
}

/// A scrollbar thumb being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ThumbDrag {
    /// `Tab::id` of the tab being scrolled.
    tab: u64,
    /// Window y of the track's top, and its length.
    origin: f32,
    track: f32,
    /// Mouse y minus the thumb's top when the drag started.
    grab: f32,
    /// The thumb now, relative to the track.
    thumb: Thumb,
    /// Row height estimate and document height, frozen for the drag so the
    /// thumb stays under the mouse while rows get measured. Not used at the
    /// ends of the track, which go to the ends of the document.
    avg: f32,
    content: f32,
    /// Set while the drag is pinned to an end of the track so leaving the end
    /// rebases the frozen estimate onto the newly measured endpoint.
    pinned_end: Option<scroll::End>,
}

/// Source of unique `Tab::id` and `Tab::doc_id` values.
static NEXT_TAB_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_id() -> u64 {
    NEXT_TAB_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq)]
enum CloseRequest {
    Tab,
    Window,
    Quit,
}

struct Tab {
    editor: Option<Box<Editor>>,
    warning: Option<SharedString>,
    missing_notice: bool,
    confirm_close: Option<CloseRequest>,
    /// Unique among tabs, so a scrollbar drag knows if its tab is still active.
    id: u64,
    /// Fresh on every tab creation and document reload, scoping per-row GPUI
    /// element state (e.g. animated `img` frame indices) so another tab or
    /// replaced image never inherits an out-of-bounds frame index.
    doc_id: u64,
    path: PathBuf,
    base_dir: Arc<Path>,
    title: SharedString,
    doc: Arc<Document>,
    rows: Arc<Rows>,
    code_scroll: CodeScrollMap,
    /// The image each math and diagram block showed last, kept on screen
    /// while an edited one renders again.
    shown: ShownMap,
    mtime: Option<SystemTime>,
    /// File state (`(mtime, byte_len)`, or `None` when missing) of each local
    /// image when `doc` was last loaded, so live reload only evicts images
    /// whose file changed, appeared, or disappeared (see `forget_images`).
    image_stamps: HashMap<PathBuf, ImageStamp>,
    list: ListState,
    /// Pixels of a key scroll (arrows, PageUp/PageDown, Space) still to go,
    /// either way, once the next frame has measured the rows they cross.
    scroll_rest: f32,
    /// Smooth wheel scrolling and touchpad flings.
    motion: Motion,
    /// Selected text, if any. Cleared when the document is replaced, since
    /// its positions may point elsewhere then.
    selection: Option<Selection>,
    /// The texts the last frame drew, for finding the one under the mouse.
    hits: Hits,
}

const MISSING_FILE: &str = "File unavailable on disk. Showing the last loaded copy.";

impl Tab {
    fn new(path: PathBuf, res: FileResult) -> Self {
        let title = tab_title(&path).into();
        let base_dir: Arc<Path> = path
            .parent()
            .map(Arc::from)
            .unwrap_or_else(|| Arc::from(Path::new("/")));
        let (doc, mtime) = res.unwrap_or_else(|(e, stamp)| (error_doc(&path, &e), stamp));
        let rows = Arc::new(Rows::from_document(&doc));
        let list = ListState::new(rows.len(), ListAlignment::Top, px(LIST_OVERDRAW));
        let image_stamps = snapshot_image_stamps(&doc, &base_dir);
        Self {
            editor: None,
            warning: None,
            missing_notice: false,
            confirm_close: None,
            id: next_id(),
            doc_id: next_id(),
            path,
            base_dir,
            title,
            doc: Arc::new(doc),
            rows,
            code_scroll: CodeScrollMap::default(),
            shown: ShownMap::default(),
            mtime,
            image_stamps,
            list,
            scroll_rest: 0.,
            motion: Motion::default(),
            selection: None,
            hits: Hits::default(),
        }
    }

    // Return the old document so explicit reload can evict its images
    // even when preserving an existing editing session.
    fn reload_markdown(&mut self) -> Arc<Document> {
        if self.dirty() {
            return self.doc.clone();
        }
        let mtime = modified(&self.path);
        let bytes = std::fs::read(&self.path);
        if let (Some(ed), Ok(data)) = (&self.editor, &bytes)
            && ed.buffer.text.as_bytes() == data
        {
            self.mtime = mtime;
            return self.doc.clone();
        }
        self.editor = None;
        self.replace(parse_file(bytes, mtime)).0
    }

    /// The estimated height above the viewport and of the whole document,
    /// and the row height estimate behind them: unmeasured rows count as
    /// the average measured one.
    fn extent(&self) -> (f32, f32, f32) {
        let all = measured(&self.list, usize::MAX);
        let avg = all.average();
        let top = self.list.logical_scroll_top();
        let above = measured(&self.list, top.item_ix).estimate(avg) + f32::from(top.offset_in_item);
        (above, all.estimate(avg), avg)
    }

    /// How far the list can scroll up and down from here without crossing a
    /// row that isn't measured: `scroll_by` counts unmeasured rows as 0 px,
    /// so it would skip them. That's the measured rows around the scroll
    /// top, wherever they are (a jump to `Bottom` or an anchor leaves a gap
    /// of unmeasured rows above it), keeping the viewport inside them going
    /// down. Nothing at all while the row at the scroll top has no height.
    fn room(&self) -> Room {
        let top = self.list.logical_scroll_top();
        let count = self.list.item_count();
        if top.item_ix >= count {
            // Either empty, or `scroll_to_end()` just parked past the last row
            // waiting for GPUI's next layout to position the viewport from the
            // end. Treat it as zero room either way until layout resolves it,
            // while still reporting `bottom: true` so downward input is dropped.
            return Room {
                up: 0.,
                down: 0.,
                top: count == 0,
                bottom: true,
            };
        }
        if self.unmeasured() {
            return Room::default();
        }
        let run = scroll::measured_run(top.item_ix, count, |ix| measured(&self.list, ix).measured);
        let height = |ix| measured(&self.list, ix).height;
        let now = height(top.item_ix) + f32::from(top.offset_in_item);
        let viewport = f32::from(self.list.viewport_bounds().size.height);
        Room {
            up: (now - height(run.start)).max(0.),
            down: (height(run.end) - viewport - now).max(0.),
            top: run.start == 0,
            bottom: run.end == count,
        }
    }

    fn motion_room(&self) -> Room {
        match self.editor.as_deref() {
            Some(ed) if ed.source => ed.room(),
            _ => self.room(),
        }
    }

    fn scroll_by(&mut self, step: f32) {
        match self.editor.as_deref_mut() {
            Some(ed) if ed.source => ed.scroll_by(step),
            _ => self.list.scroll_by(px(step)),
        }
    }

    /// Scrolls `dy` px but stays within the measured rows (`Tab::room`),
    /// like GPUI's own wheel handler. Does nothing right after a reload,
    /// reset or jump, before the rows at the scroll top have a height.
    fn scroll_measured(&mut self, dy: f32) {
        let (now, _) = self.motion_room().split(dy);
        self.scroll_by(now);
    }

    /// Limits the running glide to the room left to the document's edges,
    /// before a new wheel step adds to it.
    fn limit_motion(&mut self) {
        if self.editing() {
            let room = self.motion_room();
            self.motion.limit(-room.up, room.down);
            return;
        }
        let (above, content, _) = self.extent();
        let viewport = f32::from(self.list.viewport_bounds().size.height);
        self.motion
            .limit(-above, (content - above - viewport).max(0.));
    }

    /// True when the row at the scroll top has no height yet: right after a
    /// reload or resize, or a jump to rows no frame has laid out. Scrolling
    /// by pixels from there would skip rows; the next frame measures them.
    fn unmeasured(&self) -> bool {
        let ix = self.list.logical_scroll_top().item_ix;
        ix < self.list.item_count() && {
            let m = |end| measured(&self.list, end).measured;
            m(ix + 1) == m(ix)
        }
    }

    /// Called at the start of each frame: scrolls this frame's part of a
    /// wheel glide or fling. Returns true while it goes on.
    fn advance_motion(&mut self, now: Instant) -> bool {
        if !self.motion.is_active() {
            return false;
        }
        if !self.editing() && self.unmeasured() {
            // Just reset (resized, reloaded) or jumped: wait for the rows'
            // heights.
            return true;
        }
        let room = self.motion_room();
        // Not 0.5 px: a wheel step must still cover a fraction a touchpad
        // left. A stray float error only costs one more frame.
        if room.at_edge(self.motion.direction()) {
            self.motion.stop();
            return false;
        }
        // Only cross rows the last frame measured (its overdraw reaches
        // `LIST_OVERDRAW` past both edges): unmeasured rows count as 0 px,
        // so a longer step could skip them. The rest waits for the next
        // frame to measure the rows it will cross.
        let step = self.motion.tick_within(
            now,
            -room.up.min(MEASURED_STEP),
            room.down.min(MEASURED_STEP),
        );
        self.scroll_by(step);
        self.motion.is_active()
    }

    /// Scrolls to the row and offset at estimated position `pos`.
    fn scroll_to_estimate(&mut self, pos: f32, avg: f32) {
        let (item_ix, offset) = scroll::locate(pos, self.list.item_count(), |ix| {
            measured(&self.list, ix).estimate(avg)
        });
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(offset),
        });
        self.scroll_rest = 0.;
    }

    /// To the top of the document (`Top`, or the thumb dragged up to the
    /// end of its track).
    fn scroll_to_top(&mut self) {
        self.list.scroll_to(ListOffset::default());
        self.scroll_rest = 0.;
        self.motion.stop();
    }

    /// To the end of the document (`Bottom`, or the thumb dragged down to
    /// the end of its track). Scrolls past the last row so GPUI fills the
    /// viewport upward from the end with the rows' real heights, even when
    /// middle rows are unmeasured (0 px in the SumTree) or the estimate of
    /// the last ones is far off.
    fn scroll_to_end(&mut self) {
        self.list.scroll_to(ListOffset {
            item_ix: self.list.item_count(),
            offset_in_item: px(0.),
        });
        self.scroll_rest = 0.;
        self.motion.stop();
    }

    /// A key scroll of `dy` px, on top of what's left of the last one
    /// either way. It goes at once as far as the rows are measured, and the
    /// rest frame by frame (`continue_scroll`), so it never skips a row:
    /// right after opening, a reload, a resize or a jump, a long way down
    /// with a tall window, or keys repeating faster than frames.
    fn scroll_keys(&mut self, dy: f32) {
        self.motion.stop();
        self.scroll_rest += dy;
        self.continue_scroll();
    }

    /// Called at the start of each frame: scrolls what the measured rows
    /// allow of a key scroll's rest. Returns true while some is left, so
    /// the caller asks for another frame.
    fn continue_scroll(&mut self) -> bool {
        if self.scroll_rest == 0. {
            return false;
        }
        let (now, rest) = self.room().split(self.scroll_rest);
        self.scroll_rest = rest;
        self.list.scroll_by(px(now));
        rest != 0.
    }

    /// Swaps in a newly loaded document, keeping the scroll position on the
    /// same block. Returns the previous document and its local image stamps.
    fn replace(&mut self, res: FileResult) -> (Arc<Document>, HashMap<PathBuf, ImageStamp>) {
        let (doc, mtime) = res.unwrap_or_else(|(e, stamp)| (error_doc(&self.path, &e), stamp));
        let rows = Arc::new(Rows::from_document(&doc));
        let top = self.list.logical_scroll_top();
        let mapped = rows.remap_row(&doc.blocks, &self.rows, &self.doc.blocks, top.item_ix);
        self.list.reset(rows.len());
        self.list.scroll_to(ListOffset {
            item_ix: mapped.item_ix,
            offset_in_item: if mapped.reset_offset {
                px(0.)
            } else {
                top.offset_in_item
            },
        });
        self.scroll_rest = 0.;
        // A glide would move before the new rows are laid out (all 0 px).
        self.motion.stop();
        self.code_scroll.borrow_mut().clear();
        self.selection = None;
        self.shown.borrow_mut().carry_over(&self.doc, &doc);
        self.doc_id = next_id();
        self.rows = rows;
        self.mtime = mtime;
        self.missing_notice = false;
        let next_stamps = snapshot_image_stamps(&doc, &self.base_dir);
        let prev_stamps = std::mem::replace(&mut self.image_stamps, next_stamps);
        let old_doc = std::mem::replace(&mut self.doc, Arc::new(doc));
        (old_doc, prev_stamps)
    }
}

/// On-disk state of a local image file: `Some((mtime, byte_len))` when
/// readable via `stat`, `None` when missing/unreadable.
type ImageStamp = Option<(Option<SystemTime>, u64)>;

fn file_stamp(path: &Path) -> ImageStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

fn snapshot_image_stamps(doc: &Document, base_dir: &Path) -> HashMap<PathBuf, ImageStamp> {
    let mut images = Vec::new();
    render::local_images(&doc.blocks, base_dir, &mut images);
    let mut stamps = HashMap::new();
    for resource in images {
        if let gpui::Resource::Path(path) = resource {
            stamps
                .entry(path.to_path_buf())
                .or_insert_with(|| file_stamp(&path));
        }
    }
    stamps
}

/// Removes the local images `docs` show from GPUI's image cache, which
/// holds them for the whole app by path (load errors included), and frees
/// their textures: the next frame reads them from disk again. With
/// `prev_stamps`, only images whose file state changed (appeared, vanished,
/// or changed mtime/size) since the previous load are forgotten, so unchanged
/// ones don't blink.
///
/// Another tab showing the same image just loads it again when drawn, and
/// a texture dropped while still drawn somewhere is uploaded again.
fn forget_images(
    docs: [&Document; 2],
    base_dir: &Path,
    prev_stamps: Option<&HashMap<PathBuf, ImageStamp>>,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    let mut images = Vec::new();
    for doc in docs {
        render::local_images(&doc.blocks, base_dir, &mut images);
    }
    let mut seen = std::collections::HashSet::new();
    for resource in images {
        if !seen.insert(resource.clone()) {
            continue;
        }
        if let Some(prev) = prev_stamps {
            let gpui::Resource::Path(path) = &resource else {
                continue;
            };
            if prev.get(path.as_ref()) == Some(&file_stamp(path)) {
                continue;
            }
        }
        if let Some(Ok(image)) = cx.take_asset::<gpui::ImgResourceLoader>(&resource) {
            cx.drop_image(image, window.as_deref_mut());
        }
    }
}

/// The file name, or the whole path when there's none (`/`, `..`).
fn tab_title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn error_doc(path: &Path, err: &str) -> Document {
    markdown::parse(&format!(
        "# Could not open file\n\n`{}`\n\n> {}\n",
        path.display(),
        err
    ))
}

/// A text position under the mouse, and the drawn text it's in.
struct TextAt {
    pos: Pos,
    /// The drawn text, which starts `base` bytes into the one at `pos.key`.
    text: SharedString,
    base: usize,
}

/// The text position under `position`, from the texts the last frame drew
/// (`hits`). The point is kept inside the document's `viewport` first, so
/// dragging past its edge selects up to what's visible there.
fn text_at(hits: &[TextHit], viewport: Bounds<Pixels>, position: Point<Pixels>) -> Option<TextAt> {
    if viewport.size.height <= px(1.) {
        return None;
    }
    let y = selection::clamp_to_view(
        f32::from(position.y),
        f32::from(viewport.top()),
        f32::from(viewport.bottom()),
    );
    let p = point(position.x, px(y));
    let mut order: Vec<&TextHit> = hits.iter().collect();
    order.sort_by(|a, b| (&a.key, a.base).cmp(&(&b.key, b.base)));
    let rects: Vec<selection::Rect> = order
        .iter()
        .map(|h| {
            let b = h.layout.bounds();
            selection::Rect {
                left: f32::from(b.left()),
                top: f32::from(b.top()),
                right: f32::from(b.right()),
                bottom: f32::from(b.bottom()),
            }
        })
        .collect();
    let (ix, snap) = selection::pick(&rects, f32::from(p.x), f32::from(p.y))?;
    let hit = order[ix];
    let local = match snap {
        Snap::Start => 0,
        Snap::End => hit.text.len(),
        Snap::Inside => closest_index(&hit.layout, &hit.text, p),
    };
    Some(TextAt {
        pos: Pos {
            key: hit.key.clone(),
            offset: hit.base + local,
        },
        text: hit.text.clone(),
        base: hit.base,
    })
}

/// The character boundary of `text` nearest to `p`: GPUI's lookup gives
/// the start of the character under the point, which is the wrong side
/// past its middle.
fn closest_index(layout: &TextLayout, text: &str, p: Point<Pixels>) -> usize {
    match layout.index_for_position(p) {
        Err(i) => selection::floor_boundary(text, i),
        Ok(i) => {
            let i = selection::floor_boundary(text, i);
            let next = selection::next_boundary(text, i);
            match (
                layout.position_for_index(i),
                layout.position_for_index(next),
            ) {
                (Some(a), Some(b)) if a.y == b.y && b.x - p.x < p.x - a.x => next,
                _ => i,
            }
        }
    }
}

pub struct Fonts {
    pub ui: SharedString,
    pub mono: SharedString,
}

/// Parent directory of `path`, skipping empty parents (e.g. a bare file name).
fn parent_dir(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    (!dir.as_os_str().is_empty()).then(|| dir.to_path_buf())
}

/// Pick the starting directory for the open-file dialog:
/// active tab's parent → last opened directory in this session → process cwd.
fn resolve_open_directory(
    active_file: Option<&Path>,
    last_open_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let active_dir = active_file.and_then(parent_dir);
    [active_dir.as_deref(), last_open_dir, cwd]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .map(Path::to_path_buf)
}

/// Shows the Open dialog starting in `directory`. Both the viewer and the
/// app-level fallback (no window, or none focused) use the same options.
pub fn prompt_open(
    directory: Option<PathBuf>,
    cx: &mut App,
) -> impl std::future::Future<Output = Result<Option<Vec<PathBuf>>, ()>> + use<> {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Open Markdown".into()),
        directory,
    });
    async move { rx.await.map_err(|_| ())?.map_err(|_| ()) }
}

/// Where the Open dialog starts when no viewer can suggest a directory.
pub fn default_open_directory() -> Option<PathBuf> {
    resolve_open_directory(None, None, std::env::current_dir().ok().as_deref())
}

pub struct Viewer {
    prefs: Preferences,
    panel: Option<settings::Panel>,
    vim_register: vim::Register,
    tabs: Tabs<Tab>,
    tab_scroll: gpui::ScrollHandle,
    revealed_tab: Option<(u64, Pixels, bool)>,
    focus: FocusHandle,
    fonts: Fonts,
    window_title: SharedString,
    last_open_dir: Option<PathBuf>,
    traced_startup: bool,
    thumb_drag: Option<ThumbDrag>,
    zoom_pixels: f32,
    /// `Tab::id` of the tab whose text is being selected with the mouse.
    selecting: Option<u64>,
    /// Where the context menu is open, in window coordinates.
    menu: Option<Point<Pixels>>,
    completion: Option<Box<completion::Completion>>,
    open_error: bool,
    pdf_toast: Option<gpui::Task<()>>,
    /// Code block whose copy button is showing the "copied" check mark (`Tab::id`, block `Key`).
    copied_code: Option<(u64, selection::Key)>,
    copied_code_task: Option<gpui::Task<()>>,
}

impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Viewer {
    pub fn new(
        loaded: Vec<Loaded>,
        fonts: Fonts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |this, cx| this.may_close(CloseRequest::Window, cx))
                .unwrap_or(true)
        });
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();

        // Cheap live-reload: stat open files periodically.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(750))
                    .await;
                if this.update(cx, |this, cx| this.poll_changes(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            prefs: cx.try_global::<Preferences>().cloned().unwrap_or_default(),
            panel: None,
            vim_register: Default::default(),
            tabs: Tabs::default(),
            tab_scroll: Default::default(),
            revealed_tab: None,
            focus,
            fonts,
            window_title: SharedString::default(),
            last_open_dir: None,
            traced_startup: false,
            thumb_drag: None,
            zoom_pixels: 0.,
            selecting: None,
            menu: None,
            completion: Default::default(),
            open_error: false,
            pdf_toast: None,
            copied_code: None,
            copied_code_task: None,
        };
        this.add_loaded(loaded);
        this
    }

    pub(crate) fn copy_code(
        &mut self,
        key: selection::Key,
        code: SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tabs.active().map(|t| t.id) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(code.into()));
        self.copied_code = Some((tab_id, key.clone()));
        self.copied_code_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |v, cx| {
                if v.copied_code.as_ref() == Some(&(tab_id, key)) {
                    v.copied_code = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn record_dir(&mut self, path: &Path) {
        if let Some(dir) = parent_dir(path).filter(|d| d.is_dir()) {
            self.last_open_dir = Some(dir);
        }
    }

    pub fn open_dialog_directory(&self) -> Option<PathBuf> {
        resolve_open_directory(
            self.tabs.active().map(|t| t.path.as_path()),
            self.last_open_dir.as_deref(),
            std::env::current_dir().ok().as_deref(),
        )
    }

    fn add_loaded(&mut self, loaded: Vec<Loaded>) {
        for (path, res) in loaded {
            self.show_path(path, |path| (path, res));
        }
    }

    /// Switches to `path`'s tab if it's open, or else gives it a new tab with
    /// what `load` returns. Startup and `open_paths` both go through here, so
    /// the last path of a batch ends up active either way.
    fn show_path(&mut self, path: PathBuf, load: impl FnOnce(PathBuf) -> Loaded) {
        self.menu = None;
        self.record_dir(&path);
        if !self.tabs.activate_first(|t| t.path == path) {
            let (path, res) = load(path);
            self.tabs.push(Tab::new(path, res));
        }
    }

    /// Opens `paths` in order, skipping directories: an open file switches
    /// to its tab, a new one gets a tab. The last path ends up active, as at
    /// startup, whether it was open already or not.
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for p in openable(paths) {
            self.show_path(p, load);
        }
        cx.notify();
    }

    pub fn open_failed(&mut self, cx: &mut Context<Self>) {
        self.open_error = true;
        cx.notify();
    }

    /// Scrolls the tab showing `path` (the current tab for `None`) to the
    /// heading whose slug is `anchor`, wherever it's nested.
    pub fn scroll_to_anchor(&mut self, path: Option<&Path>, anchor: &str, cx: &mut Context<Self>) {
        self.jump(
            path,
            Some(anchor),
            |blocks| links::heading_place(blocks, anchor),
            cx,
        );
    }

    /// Scrolls the current tab to the definition of the footnote `label`.
    pub fn scroll_to_footnote(&mut self, label: &str, cx: &mut Context<Self>) {
        self.jump(
            None,
            None,
            |blocks| links::footnote_place(blocks, label),
            cx,
        );
    }

    /// Scrolls the tab showing `path` (the current tab for `None`) to the
    /// row that draws the place `find` picks. Nothing moves if it finds none.
    fn jump(
        &mut self,
        path: Option<&Path>,
        anchor: Option<&str>,
        find: impl FnOnce(&[Block]) -> Option<Place>,
        cx: &mut Context<Self>,
    ) {
        let tab = match path {
            Some(p) => {
                let target = normalize(p);
                self.tabs.iter_mut().find(|t| t.path == target)
            }
            None => self.tabs.active_mut(),
        };
        let Some(tab) = tab else { return };
        if let Some(anchor) = anchor
            && let Some(ed) = tab.editor.as_mut().filter(|e| e.source)
        {
            if let Some(at) = markdown::heading_offset(&ed.buffer.text, anchor) {
                ed.buffer.goto(at, false);
                ed.reveal = true;
                cx.notify();
            }
            return;
        }
        if tab.live().is_some() {
            tab.preview();
        }
        if let Some(place) = find(&tab.doc.blocks)
            && let Some(row_ix) = tab.rows.row_for_place(place)
        {
            tab.list.scroll_to(ListOffset {
                item_ix: row_ix,
                offset_in_item: px(0.),
            });
            tab.scroll_rest = 0.;
            tab.motion.stop();
            cx.notify();
        }
    }

    fn poll_changes(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in self.tabs.iter_mut() {
            if tab.path.as_os_str().is_empty() || tab.dirty() {
                continue;
            }
            if tab.editing() || tab.live().is_some() {
                continue;
            }
            let now = modified(&tab.path);
            if now.is_none() && tab.mtime.take().is_some() {
                tab.missing_notice = true;
                changed = true;
            }
            if needs_reload(tab.mtime, now) {
                tab.editor = None;
                let (_, res) = load(tab.path.clone());
                let (old, prev_stamps) = tab.replace(res);
                forget_images(
                    [&old, &tab.doc],
                    &tab.base_dir,
                    Some(&prev_stamps),
                    None,
                    cx,
                );
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.menu = None;
        if self.tabs.iter().nth(ix).is_some_and(Tab::dirty) {
            self.tabs.activate(ix);
            self.tabs.active_mut().unwrap().confirm_close = Some(CloseRequest::Tab);
            cx.notify();
            return;
        }
        self.remove_tab(ix, cx);
    }

    fn remove_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.tabs.close(ix).is_some() {
            cx.background_executor()
                .spawn(async { crate::platform::trim_heap() })
                .detach();
            cx.notify();
        }
    }

    #[cfg(test)]
    fn active_list(&self) -> Option<&ListState> {
        self.tabs.active().map(|t| &t.list)
    }

    /// A key scroll: arrows, PageUp/PageDown and Space.
    fn scroll(&mut self, dy: f32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_keys(dy);
            cx.notify();
        }
    }

    /// Mouse wheel and touchpad: a wheel step glides there smoothly, a
    /// touchpad follows the fingers and flings on when they let go.
    fn wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        self.dismiss_completion(cx);
        if event.modifiers.control {
            let dy = match event.delta {
                ScrollDelta::Lines(lines) => lines.y,
                ScrollDelta::Pixels(delta) => {
                    self.zoom_pixels += f32::from(delta.y);
                    if self.zoom_pixels.abs() < 40. {
                        return;
                    }
                    std::mem::take(&mut self.zoom_pixels)
                }
            };
            if dy != 0. {
                self.zoom_by(if dy > 0. { 10 } else { -10 }, cx);
            }
            return;
        }
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if let Some(ed) = tab.editor.as_deref_mut().filter(|ed| ed.source) {
            let dx = event.delta.pixel_delta(px(scroll::HORIZONTAL_LINE_PX)).x;
            if dx != px(0.) {
                ed.scroll_horizontal(dx);
                cx.notify();
            }
        }
        let now = Instant::now();
        match event.delta {
            ScrollDelta::Lines(lines) => {
                if lines.y == 0. {
                    return;
                }
                tab.limit_motion();
                tab.motion.wheel(-lines.y * scroll::WHEEL_LINE_PX, now);
            }
            // macOS sends the momentum after the fingers lift itself.
            ScrollDelta::Pixels(_)
                if matches!(event.touch_phase, TouchPhase::Ended) && !cfg!(target_os = "macos") =>
            {
                tab.motion.touch_end(now);
                if !tab.motion.is_active() {
                    return;
                }
            }
            ScrollDelta::Pixels(delta) => {
                if delta.y == px(0.) {
                    // Sideways (a code block's), or a touch begins: a wheel
                    // glide or a key scroll's rest goes on.
                    return;
                }
                let dy = tab.motion.touch(-f32::from(delta.y), now);
                tab.scroll_measured(dy);
            }
        }
        tab.scroll_rest = 0.;
        cx.notify();
    }

    /// A click on the scrollbar track: a page toward it, like a browser.
    fn page_toward(&mut self, up: bool, window: &Window, cx: &mut Context<Self>) {
        let p = self.page(window);
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_rest = 0.;
            tab.limit_motion();
            tab.motion.page(if up { -p } else { p }, Instant::now());
            cx.notify();
        }
    }

    fn start_thumb_drag(
        &mut self,
        y: f32,
        origin: f32,
        track: f32,
        thumb: Thumb,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        tab.motion.stop();
        tab.scroll_rest = 0.;
        let (_, content, avg) = tab.extent();
        self.thumb_drag = Some(ThumbDrag {
            tab: tab.id,
            origin,
            track,
            grab: y - origin - thumb.top,
            thumb,
            avg,
            content,
            pinned_end: None,
        });
        cx.notify();
    }

    fn drag_thumb(&mut self, y: f32, cx: &mut Context<Self>) {
        let (Some(drag), Some(tab)) = (&mut self.thumb_drag, self.tabs.active_mut()) else {
            return;
        };
        if drag.tab != tab.id {
            // The tab was switched or closed during the drag.
            self.thumb_drag = None;
            cx.notify();
            return;
        }
        let room = (drag.track - drag.thumb.len).max(0.);
        drag.thumb.top = (y - drag.origin - drag.grab).clamp(0., room);
        match scroll::thumb_end(drag.thumb.top, room) {
            // The frozen estimate maps the ends of the track to a guess, which
            // falls short when the rows there are taller than the average.
            Some(scroll::End::Top) => {
                drag.pinned_end = Some(scroll::End::Top);
                tab.scroll_to_top();
            }
            Some(scroll::End::Bottom) => {
                drag.pinned_end = Some(scroll::End::Bottom);
                tab.scroll_to_end();
            }
            None => {
                if drag.pinned_end.take().is_some() {
                    // Rebase the frozen estimate onto the freshly measured end
                    // so leaving a pinned endpoint starts smoothly from there.
                    let (_, content, avg) = tab.extent();
                    if content > 0. {
                        drag.avg = avg;
                        drag.content = content;
                    }
                }
                let pos = scroll::position_for_thumb(
                    drag.thumb.top,
                    drag.thumb.len,
                    drag.content,
                    drag.track,
                    drag.track,
                );
                tab.scroll_to_estimate(pos, drag.avg);
            }
        }
        cx.notify();
    }

    /// Registers window-level drag tracking listeners so a drag continues
    /// even when the mouse leaves the window (div listeners stop at the div).
    fn track_drag(
        &self,
        left_up_only: bool,
        on_move: impl Fn(&mut Self, Point<Pixels>, &mut Context<Self>) + 'static,
        on_end: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = this.clone();
                let end_on_move = on_end.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        return;
                    }
                    moved
                        .update(cx, |this, cx| {
                            if e.pressed_button == Some(MouseButton::Left) {
                                on_move(this, e.position, cx);
                            } else {
                                // Released where we didn't see it.
                                end_on_move(this, cx);
                            }
                        })
                        .ok();
                });
                let released = this.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && (!left_up_only || e.button == MouseButton::Left)
                    {
                        released.update(cx, |this, cx| on_end(this, cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// While the thumb is dragged, follows the mouse anywhere, even outside
    /// the window (a div's listeners only see it over the div).
    fn track_thumb_drag(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_drag(
            true,
            |this, pos, cx| this.drag_thumb(f32::from(pos.y), cx),
            |this, cx| {
                this.thumb_drag = None;
                cx.notify();
            },
            cx,
        )
    }

    /// The scrollbar at the right edge of the document, when it overflows.
    fn render_scrollbar(
        &self,
        track: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.tabs.active()?;
        let drag = self.thumb_drag;
        let thumb = match drag {
            Some(drag) => drag.thumb,
            None => {
                let (top, content, _) = tab.extent();
                scroll::thumb(top, content, track, track)?
            }
        };
        let dragging = drag.is_some();
        // The notice may move the list during this frame. Read the painted
        // viewport at mouse-down rather than capturing the previous layout.
        let origin = |this: &Self| {
            this.tabs
                .active()
                .filter(|t| !t.editing())
                .map_or(TAB_BAR_HEIGHT, |t| {
                    f32::from(t.list.viewport_bounds().top()).max(TAB_BAR_HEIGHT)
                })
        };
        let idle = theme.muted.opacity(0.45);
        let active = theme.muted.opacity(0.8);
        Some(
            div()
                .id("scrollbar")
                .group("scrollbar")
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(SCROLLBAR_WIDTH))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        // Not a click on the document, which would stop the glide.
                        cx.stop_propagation();
                        let y = f32::from(e.position.y) - origin(this);
                        this.page_toward(y < thumb.top, window, cx);
                    }),
                )
                .child(
                    div()
                        .id("scrollbar-thumb")
                        .absolute()
                        .top(px(thumb.top))
                        .h(px(thumb.len))
                        .right(px(3.))
                        .w(px(if dragging { 8. } else { 6. }))
                        .rounded_full()
                        .bg(if dragging { active } else { idle })
                        .group_hover("scrollbar", |s| s.w(px(8.)).bg(active))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.start_thumb_drag(
                                    f32::from(e.position.y),
                                    origin(this),
                                    track,
                                    thumb,
                                    cx,
                                );
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// True when the active tab has text selected.
    pub fn has_selection(&self) -> bool {
        self.tabs
            .active()
            .and_then(|t| t.selection.as_ref())
            .is_some_and(|s| !s.is_empty())
    }

    /// The selected text of the active tab, if any.
    fn selected_text(&self) -> Option<String> {
        let tab = self.tabs.active()?;
        let sel = tab.selection.as_ref().filter(|s| !s.is_empty())?;
        Some(selection::copy_text(&tab.doc, sel)).filter(|t| !t.is_empty())
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        self.may_close(CloseRequest::Quit, cx)
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active()
            && let Some(ed) = tab.editor.as_ref().filter(|e| e.source || e.live.is_some())
        {
            if let Some(grid) = ed.live.as_ref().and_then(|l| l.grid) {
                cx.write_to_clipboard(ClipboardItem::new_string(grid.copied(&ed.buffer)));
                return;
            }
            let sel = ed.buffer.selection();
            if !sel.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(ed.buffer.text[sel].to_owned()));
            }
            return;
        }
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// On Linux, selected text is also the primary selection, which a
    /// middle click pastes elsewhere.
    fn share_primary(&self, cx: &mut Context<Self>) {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if let Some(text) = self.selected_text() {
            cx.write_to_primary(ClipboardItem::new_string(text));
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let _ = cx;
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_mut() {
            if let Some(ed) = tab.editor.as_mut().filter(|e| e.source || e.live.is_some()) {
                let end = ed.buffer.text.len();
                ed.buffer.goto(0, false);
                ed.buffer.goto(end, true);
                if ed.live.is_some() {
                    tab.update_live();
                }
                cx.notify();
                return;
            }
            tab.selection = selection::select_all(&tab.doc);
            self.share_primary(cx);
            cx.notify();
        }
    }

    /// A left click in the document: starts a selection there (or extends
    /// it, with Shift). A double click selects a word, a triple click a
    /// line; a click beside any text clears it.
    fn start_selection(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let Some(at) = text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position) else {
            tab.selection = None;
            cx.notify();
            return;
        };
        let local = at.pos.offset - at.base;
        let span = |r: std::ops::Range<usize>| Selection {
            anchor: Pos {
                key: at.pos.key.clone(),
                offset: at.base + r.start,
            },
            head: Pos {
                key: at.pos.key.clone(),
                offset: at.base + r.end,
            },
            all: false,
        };
        tab.selection = Some(match e.click_count {
            0 | 1 => match tab.selection.take() {
                Some(old) if e.modifiers.shift => Selection {
                    anchor: old.anchor,
                    head: at.pos.clone(),
                    all: false,
                },
                _ => Selection::caret(at.pos.clone()),
            },
            2 => span(selection::word_at(&at.text, local)),
            _ => span(selection::line_at(&at.text, local)),
        });
        // A double or triple click is done; a single one goes on with a drag.
        self.selecting = (e.click_count <= 1).then_some(tab.id);
        self.share_primary(cx);
        cx.notify();
    }

    /// The mouse moved with the button down: the selection follows it.
    fn drag_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if self.selecting != Some(tab.id) {
            // The tab was switched or closed during the drag.
            self.selecting = None;
            return;
        }
        let at = text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), position);
        if let (Some(at), Some(sel)) = (at, tab.selection.as_mut())
            && sel.head != at.pos
        {
            sel.head = at.pos;
            sel.all = false;
            cx.notify();
        }
    }

    fn end_selection(&mut self, cx: &mut Context<Self>) {
        if self.selecting.take().is_some() {
            self.share_primary(cx);
        }
    }

    /// While text is selected with the mouse, follows it anywhere, even
    /// outside the window (a div's listeners only see it over the div).
    fn track_selection(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.track_drag(
            false,
            |this, pos, cx| this.drag_selection(pos, cx),
            |this, cx| this.end_selection(cx),
            cx,
        )
    }

    /// The context menu: Copy (when text is selected) and Select All. Any
    /// other click, or Escape, closes it.
    fn render_menu(
        &self,
        at: Point<Pixels>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shortcut = |key: &str| {
            if cfg!(target_os = "macos") {
                format!("⌘{key}")
            } else {
                format!("Ctrl+{key}")
            }
        };
        let item = |id: &'static str, label: &'static str, key: String, enabled: bool| {
            div()
                .id(id)
                .mx_1()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .flex()
                .justify_between()
                .gap_6()
                // A no-op outside tests (GPUI's `test-support`).
                .debug_selector(move || id.into())
                .text_color(if enabled { theme.fg } else { theme.muted })
                .when(enabled, |d| d.hover(|s| s.bg(theme.hover)))
                .child(label)
                .child(div().text_color(theme.muted).child(key))
        };
        let close_menu = canvas(|_, _, _| {}, {
            let this = cx.weak_entity();
            move |_, _, window, _| {
                // Runs before the document's own listeners, so a right
                // click elsewhere reopens the menu there.
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        this.update(cx, |this, cx| {
                            this.menu = None;
                            cx.notify();
                        })
                        .ok();
                    }
                });
            }
        })
        .absolute()
        .size_0();
        let copy = self.has_selection();
        let cell = self.tabs.active().and_then(Tab::live).and_then(|l| l.cell);
        div().child(close_menu).child(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("context-menu")
                            .occlude()
                            .py_1()
                            .min_w(px(160.))
                            .bg(theme.bar_bg)
                            .border_1()
                            .border_color(theme.border)
                            .rounded_md()
                            .shadow_md()
                            .text_sm()
                            .children(cell.into_iter().flat_map(|c| c.actions()).map(
                                |(id, label, action)| {
                                    item(id, label, String::new(), true).on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.table_action(action, cx);
                                        }),
                                    )
                                },
                            ))
                            .when(cell.is_none(), |d| {
                                d.child(item("menu-copy", "Copy", shortcut("C"), copy).when(
                                    copy,
                                    |d| {
                                        d.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.menu = None;
                                                this.copy(cx);
                                                cx.notify();
                                            }),
                                        )
                                    },
                                ))
                                .child(
                                    item("menu-select-all", "Select All", shortcut("A"), true)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.menu = None;
                                                this.select_all(cx);
                                            }),
                                        ),
                                )
                            }),
                    ),
            )
            .with_priority(1),
        )
    }

    fn page(&self, window: &Window) -> f32 {
        (f32::from(window.viewport_size().height) - 80.).max(100.)
    }

    fn render_tab_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("tab-bar")
            .debug_selector(|| "tab-strip".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .track_scroll(&self.tab_scroll)
            .flex()
            .flex_row()
            .overflow_x_scroll()
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let active = ix == self.tabs.active_index();
                let id = tab.id;
                div()
                    .id(("tab", id))
                    .when(!tab.path.as_os_str().is_empty(), |tab| {
                        let viewer = cx.weak_entity();
                        tab.tooltip(move |_, cx| files::tab_path_hint(viewer.clone(), id, cx))
                    })
                    .debug_selector(move || format!("tab-{ix}"))
                    .group("tab")
                    .max_w_full()
                    .min_w_0()
                    .flex_none()
                    .h_full()
                    .pl_3()
                    .pr_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_r_1()
                    .border_color(theme.border)
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme.bg).text_color(theme.fg))
                    .when(!active, |d| {
                        d.text_color(theme.muted).hover(|s| s.bg(theme.hover))
                    })
                    .when(tab.dirty(), |d| {
                        d.child(div().text_color(theme.link).child("●"))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(self.prefs.tab_label(&tab.title)),
                    )
                    .child(
                        div()
                            .id(("close", ix))
                            .debug_selector(move || format!("tab-close-{ix}"))
                            .flex_none()
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_color(theme.muted)
                            .hover(|s| s.bg(theme.hover).text_color(theme.fg))
                            .child("×")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tabs.activate(ix);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| this.close_tab(ix, cx)),
                    )
            }))
    }

    fn render_empty(&self, theme: &Theme) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(theme.muted)
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("mdeditor"),
            )
            .child(format!(
                "Drop a Markdown file here, press {} to open, or {} to create",
                self.prefs.hint("o"),
                self.prefs.hint("n")
            ))
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.current_theme(window.appearance());

        if !self.traced_startup {
            self.traced_startup = true;
            let trace = std::env::var_os("MDVIEW_TRACE_STARTUP");
            window.on_next_frame(move |_, cx| {
                if let Some(ref mode) = trace {
                    let start = *crate::START.get().unwrap();
                    eprintln!("first frame: {:?}", start.elapsed());
                    if mode == "quit" {
                        cx.quit();
                        return;
                    }
                }
                // Reclaim transient startup heap/arena pages (such as parallel
                // shader pipeline compilation) after the first frame is drawn.
                cx.background_executor()
                    .spawn(async { crate::platform::trim_heap() })
                    .detach();
            });
        }

        let title: SharedString = match self.tabs.active() {
            Some(t) => format!("{} — mdeditor", t.title).into(),
            None => "mdeditor".into(),
        };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }

        // The document's size: the window minus the tab bar.
        let win_size = window.viewport_size();
        if let Some(panel) = &mut self.panel {
            panel.check_menu_bounds(win_size);
        }
        // Reveal on activation and geometry changes only. Ordinary redraws
        // must not undo a horizontal scroll to a different tab.
        let target = self
            .tabs
            .active()
            .map(|tab| (tab.id, win_size.width, tab.dirty()));
        if self.revealed_tab != target {
            let narrower = self
                .revealed_tab
                .is_none_or(|(_, width, _)| width > win_size.width);
            self.revealed_tab = target;
            let ix = self.tabs.active_index();
            self.tab_scroll.scroll_to_item(ix);
            // GPUI resolves scroll_to_item using the previous frame's viewport.
            // Check again after layout on the first frame or a narrower resize.
            if ix > 0 && narrower {
                let scroll = self.tab_scroll.clone();
                window.defer(cx, move |window, _| {
                    if let Some(tab) = scroll.bounds_for_item(ix)
                        && tab.right() + scroll.offset().x > scroll.bounds().right()
                    {
                        scroll.scroll_to_item(ix);
                        window.refresh();
                    }
                });
            }
        }
        let notice = self.open_error
            || self
                .tabs
                .active()
                .is_some_and(|t| t.warning.is_some() || t.missing_notice);
        let viewport = if notice {
            self.tabs
                .active()
                .map_or(0., |t| f32::from(t.list.viewport_bounds().size.height))
        } else {
            (f32::from(win_size.height) - TAB_BAR_HEIGHT).max(0.)
        };
        let active = self.tabs.active_index();
        for (ix, tab) in self.tabs.iter_mut().enumerate() {
            if ix != active {
                // A hidden tab cannot receive the release of a handle drag.
                tab.cancel_grid_drag();
                tab.motion.stop();
                tab.confirm_close = None;
            } else if tab.editing() && tab.advance_motion(Instant::now()) {
                window.request_animation_frame();
            }
        }
        if let Some(tab) = self.tabs.active_mut().filter(|t| !t.editing()) {
            tab.finish_switch(window, cx);
            let last_bounds = tab.list.viewport_bounds().size;
            let bounds_changed = (f32::from(last_bounds.width) - f32::from(win_size.width)).abs()
                > 0.5
                || (f32::from(last_bounds.height) - viewport).abs() > 0.5;
            if bounds_changed {
                // GPUI invalidates cached row heights on width change (and
                // updates viewport height for bottom-room checks) in prepaint
                // later in this frame. Defer pending scrolls until after layout.
                if tab.scroll_rest != 0. {
                    window.defer(cx, |window, _| window.refresh());
                }
                if tab.motion.is_active() || tab.unmeasured() {
                    window.request_animation_frame();
                }
            } else {
                if tab.continue_scroll() {
                    // Draw again after this frame's layout to take the next step.
                    // (`window.refresh()` is ignored while the window draws.)
                    window.defer(cx, |window, _| window.refresh());
                }
                if tab.advance_motion(Instant::now()) {
                    window.request_animation_frame();
                }
                if tab.unmeasured() {
                    // Nothing laid out yet: draw once more so the scrollbar
                    // is sized from measured rows, not a blind guess.
                    window.request_animation_frame();
                }
            }
        }

        if let Some(drag) = self.thumb_drag
            && self.tabs.active().is_none_or(|t| t.id != drag.tab)
        {
            // Its tab was switched away or closed.
            self.thumb_drag = None;
        }
        if let Some(tab) = self.selecting
            && self.tabs.active().is_none_or(|t| t.id != tab)
        {
            // Its tab was switched away or closed.
            self.selecting = None;
        }
        let editing = self.tabs.active().is_some_and(Tab::editing);
        let live = self.tabs.active().and_then(Tab::live).is_some();
        let scrollbar = if editing {
            None
        } else {
            self.render_scrollbar(viewport, &theme, cx)
        };
        // live_row takes the previous layout, so read its caret first.
        let image_menu = self.image_menu(theme, window, cx);
        let content = match self.tabs.active() {
            Some(_) if editing => self.source_view(theme, cx).into_any_element(),
            Some(tab) => {
                // This frame's texts add themselves as they're positioned.
                tab.hits.borrow_mut().clear();
                let rcx = RenderCx {
                    zoom: self.zoom_factor(),
                    grid: tab.grid_paint(),
                    visual: tab.editor.as_ref().is_some_and(|e| e.vim.visual()),
                    theme,
                    ui_font: self.fonts.ui.clone(),
                    mono_font: self.fonts.mono.clone(),
                    base_dir: tab.base_dir.clone(),
                    viewer: cx.weak_entity(),
                    code_scroll: tab.code_scroll.clone(),
                    shown: tab.shown.clone(),
                    selection: tab.selection.clone().map(std::rc::Rc::new),
                    hits: tab.hits.clone(),
                    copied_code: self
                        .copied_code
                        .as_ref()
                        .filter(|(id, _)| *id == tab.id)
                        .map(|(_, k)| k.clone()),
                };
                let doc = tab.doc.clone();
                let rows = tab.rows.clone();
                let inline = tab.live_row();
                let numbered = self.vim_enabled() && tab.editor.is_some();
                let input = self.preview_input(tab, cx);
                div()
                    .relative()
                    .id(("tab-doc", tab.doc_id))
                    .text_size(px(render::BASE_SIZE * rcx.zoom))
                    .size_full()
                    .child(
                        list(tab.list.clone(), move |ix, window, cx| {
                            let mut render = || {
                                if let Some(row) = inline.as_ref() {
                                    if row.ix == ix {
                                        let active = row.render(&rcx);
                                        if let Some(cell) = row.cell {
                                            return render::render_row(
                                                &doc,
                                                &rows[ix],
                                                ix,
                                                &rcx,
                                                window,
                                                cx,
                                                Some((cell.col, active)),
                                            );
                                        }
                                        if row.trailing {
                                            return div()
                                                .w_full()
                                                .child(render::render_row(
                                                    &doc, &rows[ix], ix, &rcx, window, cx, None,
                                                ))
                                                .child(active)
                                                .into_any_element();
                                        }
                                        return active;
                                    }
                                    // Hide sibling blocks split from the same source line (e.g.
                                    // inline `Before $$x^2$$ after`) while that line is live-edited.
                                    if !row.trailing
                                        && row.cell.is_none()
                                        && let crate::rows::Row::Block(block) = rows[ix]
                                        && row.original_range.contains(&doc.starts[block])
                                    {
                                        return div().into_any_element();
                                    }
                                }
                                render::render_row(&doc, &rows[ix], ix, &rcx, window, cx, None)
                            };
                            let content = render();
                            if numbered
                                && let Some(view) = rcx.viewer.upgrade()
                                && let Some(tab) = view.read(cx).tabs.active()
                                && let Some(ed) = tab.editor.as_ref()
                            {
                                let b = &ed.buffer;
                                let caret = b.row(b.head);
                                let items = tab.list_lines(ix);
                                let gutter = if items.len() > 1 {
                                    vim::list_gutter(ix, items, caret, &rcx).into_any_element()
                                } else {
                                    let row = if ed.live.as_ref().is_some_and(|l| l.ix == ix) {
                                        caret
                                    } else {
                                        tab.source_line(b, ix)
                                    };
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .when(ix == 0, |d| d.mt_8())
                                        .w(px(52.))
                                        .pr_2()
                                        .text_right()
                                        .font_family(rcx.mono_font.clone())
                                        .text_sm()
                                        .text_color(if row == caret {
                                            theme.accent
                                        } else {
                                            theme.muted
                                        })
                                        .child(vim::number(row, caret).to_string())
                                        .into_any_element()
                                };
                                return div()
                                    .relative()
                                    .w_full()
                                    .pl(px(vim::PREVIEW_GUTTER))
                                    .child(content)
                                    .child(gutter)
                                    .into_any_element();
                            }
                            content
                        })
                        .without_scroll_wheel()
                        .size_full(),
                    )
                    .child(input)
                    .when(!live, |d| {
                        d.on_click(cx.listener(|this, e: &gpui::ClickEvent, _, cx| {
                            // A drag still selects rendered text across blocks.
                            if let gpui::ClickEvent::Mouse(click) = e
                                && click.down.button == MouseButton::Left
                                && click.down.click_count <= 1
                                && !click.down.modifiers.shift
                                && !this.has_selection()
                                && this.tabs.active().and_then(Tab::live).is_none()
                            {
                                this.live_click(&click.down, cx);
                            }
                        }))
                    })
                    .into_any_element()
            }
            None => self.render_empty(&theme).into_any_element(),
        };

        let confirm = self
            .tabs
            .active()
            .is_some_and(|t| t.confirm_close.is_some());
        let recording = self.panel.as_ref().is_some_and(|p| p.recording.is_some());
        div()
            .id("viewer")
            .on_action(cx.listener(|this, _: &Settings, _, cx| this.open_settings(cx)))
            .key_context(if recording || confirm {
                "Settings Recording"
            } else if self.panel.is_some() {
                "Settings"
            } else if editing || live {
                "Editor"
            } else {
                "Viewer"
            })
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.dismiss_completion(cx);
            }))
            .on_key_down(cx.listener(Self::source_key))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(10, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(-10, cx)))
            .on_action(cx.listener(|this, _: &ToggleEdit, _, cx| this.toggle(cx)))
            .on_action(cx.listener(|this, _: &NewFile, _, cx| this.new_file(cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(false, window, cx)))
            .on_action(cx.listener(|this, _: &SaveAs, window, cx| this.save(true, window, cx)))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                cx.stop_propagation();
                if this.may_close(CloseRequest::Quit, cx) {
                    cx.quit();
                }
            }))
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .font_family(self.fonts.ui.clone())
            .text_size(px(render::BASE_SIZE))
            .line_height(gpui::relative(1.6))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.tabs.is_empty() {
                    window.remove_window();
                } else {
                    this.close_tab(this.tabs.active_index(), cx);
                }
            }))
            .on_action(cx.listener(|this, action: &SelectTab, _, cx| {
                this.menu = None;
                this.tabs.activate(action.0);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| {
                this.menu = None;
                if !this.tabs.is_empty() {
                    this.tabs.next();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| {
                this.menu = None;
                if !this.tabs.is_empty() {
                    this.tabs.prev();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Reload, window, cx| {
                if this.menu.take().is_some() {
                    cx.notify();
                }
                if let Some(tab) = this.tabs.active_mut() {
                    if tab.path.as_os_str().is_empty() {
                        return;
                    }
                    let old = tab.reload_markdown();
                    // An explicit reload reads every image again.
                    forget_images([&old, &tab.doc], &tab.base_dir, None, Some(window), cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ScrollUp, _, cx| this.scroll(-60., cx)))
            .on_action(cx.listener(|this, _: &ScrollDown, _, cx| this.scroll(60., cx)))
            .on_action(cx.listener(|this, _: &PageUp, window, cx| {
                let p = this.page(window);
                this.scroll(-p, cx)
            }))
            .on_action(cx.listener(|this, _: &PageDown, window, cx| {
                let p = this.page(window);
                this.scroll(p, cx)
            }))
            .on_action(cx.listener(|this, _: &Top, _, cx| {
                if let Some(tab) = this.tabs.active_mut() {
                    tab.scroll_to_top();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| {
                // Escape closes the unsaved-changes prompt, context menu, or clears selection.
                if let Some(tab) = this.tabs.active_mut()
                    && tab.confirm_close.take().is_some()
                {
                    cx.notify();
                    return;
                }
                if this.menu.take().is_none()
                    && let Some(tab) = this.tabs.active_mut()
                {
                    tab.selection = None;
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                if let Some(tab) = this.tabs.active_mut() {
                    tab.scroll_to_end();
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.open_paths(paths.paths().to_vec(), cx);
            }))
            .child(self.toolbar(theme, window, cx))
            .when(notice, |d| d.child(self.notice(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .on_scroll_wheel(
                        cx.listener(|this, e: &ScrollWheelEvent, _, cx| this.wheel(e, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            // A click stops a glide or fling, like a tap in a browser.
                            if let Some(tab) = this.tabs.active_mut() {
                                tab.motion.stop();
                            }
                            if live
                                || this
                                    .tabs
                                    .active()
                                    .is_some_and(|t| !t.editing() && t.is_table_at(e.position))
                            {
                                let on_link = !e.modifiers.shift
                                    && e.click_count <= 1
                                    && this.tabs.active().is_some_and(|t| t.is_link_at(e.position));
                                if on_link {
                                    if let Some(tab) = this.tabs.active_mut() {
                                        tab.selection = None;
                                    }
                                } else {
                                    this.live_click(e, cx);
                                }
                            } else if this.editor().is_none() {
                                this.start_selection(e, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, e: &MouseDownEvent, _, cx| {
                            let grid = this
                                .tabs
                                .active()
                                .is_some_and(|tab| !tab.editing() && tab.is_table_at(e.position));
                            if grid {
                                this.live_click(e, cx);
                            }
                            if grid || this.editor().is_none() && !this.tabs.is_empty() {
                                this.menu = Some(e.position);
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(Self::live_drag))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::grid_release))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::grid_release))
                    .child(content)
                    .children(scrollbar)
                    .when(self.pdf_toast.is_some(), |d| {
                        d.child(self.render_pdf_toast(theme, cx))
                    })
                    .when(self.thumb_drag.is_some(), |d| {
                        d.child(self.track_thumb_drag(cx))
                    })
                    .when(self.selecting.is_some(), |d| {
                        d.child(self.track_selection(cx))
                    })
                    .when_some(self.menu, |d, at| d.child(self.render_menu(at, &theme, cx))),
            )
            .when_some(
                self.tabs
                    .active()
                    .filter(|t| t.confirm_close.is_some() && self.panel.is_none()),
                |d, tab| d.child(self.confirm_close_dialog(tab, theme, cx)),
            )
            .children(image_menu)
            .when_some(self.panel.as_ref(), |d, p| {
                d.child(self.settings_panel(p, theme, cx))
            })
    }
}

#[cfg(test)]
mod app_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;
    #[cfg(unix)]
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    fn heading(doc: &Document, ix: usize) -> String {
        match &doc.blocks[ix] {
            Block::Heading { text, .. } => text.text.clone(),
            b => panic!("block {ix} is not a heading: {b:?}"),
        }
    }

    fn all_text(doc: &Document) -> String {
        format!("{:?}", doc.blocks)
    }

    #[test]
    fn load_reads_and_parses() {
        let dir = TempDir::new("load");
        let path = dir.join("a.md");
        std::fs::write(&path, "# Title\n\nBody\n").unwrap();
        let (p, res) = load(path.clone());
        assert_eq!(p, path);
        let (doc, mtime) = res.unwrap();
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(heading(&doc, 0), "Title");
        assert_eq!(mtime, modified(&path));
        assert!(mtime.is_some());
    }

    /// The mtime must be taken *before* reading. Otherwise a save that lands
    /// between the read and the stat is recorded with the old content, and
    /// live reload never picks it up. A FIFO makes that race deterministic:
    /// reading blocks until a writer comes, and the write bumps the mtime.
    #[cfg(unix)]
    #[test]
    fn load_takes_the_mtime_before_reading() {
        let dir = TempDir::new("fifo");
        let fifo = dir.join("pipe.md");
        let ok = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "mkfifo failed");
        let before = modified(&fifo).unwrap();
        let writer = {
            let fifo = fifo.clone();
            std::thread::spawn(move || {
                // Coarse timestamps: make sure the write gets a later one.
                std::thread::sleep(Duration::from_millis(50));
                std::fs::write(&fifo, "# Saved\n").unwrap();
            })
        };
        let (doc, mtime) = load(fifo.clone()).1.unwrap();
        writer.join().unwrap();
        assert_eq!(heading(&doc, 0), "Saved");
        assert!(
            modified(&fifo).unwrap() > before,
            "the write bumps the mtime"
        );
        assert_eq!(
            mtime,
            Some(before),
            "mtime read after the content: the next live-reload poll would miss the change"
        );
    }

    #[test]
    fn load_missing_file() {
        let dir = TempDir::new("missing");
        let (p, res) = load(dir.join("nope.md"));
        assert_eq!(p, dir.join("nope.md"));
        let (err, stamp) = res.err().unwrap();
        assert_eq!(stamp, None);
        #[cfg(unix)]
        assert!(err.contains("No such file"), "{err}");
        #[cfg(windows)]
        assert!(err.contains("cannot find"), "{err}");
    }

    #[test]
    fn load_directory() {
        let dir = TempDir::new("dir");
        let (err, stamp) = load(dir.to_path_buf()).1.err().unwrap();
        assert_eq!(stamp, modified(&dir));
        #[cfg(unix)]
        assert!(err.contains("directory"), "{err}");
        #[cfg(windows)]
        assert!(err.contains("denied"), "{err}");
    }

    #[test]
    fn load_non_utf8_is_lossy() {
        let dir = TempDir::new("lossy");
        let path = dir.join("bad.md");
        std::fs::write(&path, b"# caf\xe9 \xff\n\nok\n").unwrap();
        let doc = load(path).1.unwrap().0;
        assert_eq!(heading(&doc, 0), "caf\u{FFFD} \u{FFFD}");
    }

    #[test]
    fn load_empty_file() {
        let dir = TempDir::new("empty");
        let path = dir.join("e.md");
        std::fs::write(&path, "").unwrap();
        let (doc, mtime) = load(path).1.unwrap();
        assert!(doc.blocks.is_empty());
        assert!(mtime.is_some());
    }

    #[test]
    fn normalize_paths() {
        let dir = TempDir::new("normalize");
        let file = dir.join("a.md");
        std::fs::write(&file, "x").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let canon = strip_verbatim(std::fs::canonicalize(&file).unwrap());
        // Existing files are canonicalized, so different spellings dedupe.
        assert_eq!(normalize(&file), canon);
        assert_eq!(normalize(&dir.join("sub/../a.md")), canon);
        assert_eq!(normalize(&dir.join("./a.md")), canon);
        #[cfg(windows)]
        assert!(
            !canon.as_os_str().to_string_lossy().starts_with(r"\\?\"),
            "normalize() must strip Windows verbatim prefix for ordinary paths"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&file, dir.join("link.md")).unwrap();
            assert_eq!(normalize(&dir.join("link.md")), canon);
        }
        // Missing absolute paths are kept as they are (not cleaned up).
        let missing = dir.join("sub/../missing.md");
        assert_eq!(normalize(&missing), missing);
        // Missing relative paths are made absolute against the cwd.
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            normalize(Path::new("no-such-dir-mdview/x.md")),
            cwd.join("no-such-dir-mdview/x.md")
        );
        // An existing relative path is canonicalized too.
        assert_eq!(
            normalize(Path::new("Cargo.toml")),
            strip_verbatim(std::fs::canonicalize(cwd.join("Cargo.toml")).unwrap())
        );
        // Non-UTF-8 names survive.
        #[cfg(unix)]
        {
            let raw = dir.join(OsStr::from_bytes(b"caf\xe9.md"));
            assert_eq!(normalize(&raw), raw);
        }
    }

    #[test]
    fn windows_verbatim_simplification() {
        let simp = |s: &str| {
            let units: Vec<u16> = s.encode_utf16().collect();
            simplify_windows_verbatim(&units).map(|u| String::from_utf16(&u).unwrap())
        };
        assert_eq!(
            simp(r"\\?\C:\docs\README.md").as_deref(),
            Some(r"C:\docs\README.md")
        );
        assert_eq!(simp(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(simp(r"\\?\C:\docs\").as_deref(), Some(r"C:\docs\"));
        assert_eq!(
            simp(r"\\?\UNC\server\share\docs\README.md").as_deref(),
            Some(r"\\server\share\docs\README.md")
        );
        assert_eq!(
            simp(r"\\?\unc\server\share").as_deref(),
            Some(r"\\server\share")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\console.md").as_deref(),
            Some(r"C:\docs\console.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\com0.md").as_deref(),
            Some(r"C:\docs\com0.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\com10.md").as_deref(),
            Some(r"C:\docs\com10.md")
        );
        assert_eq!(
            simp(r"\\?\C:\docs\a.nul").as_deref(),
            Some(r"C:\docs\a.nul")
        );

        // Unpaired UTF-16 surrogates in filenames survive simplification.
        let mut surrogate: Vec<u16> = r"\\?\C:\docs\".encode_utf16().collect();
        surrogate.extend_from_slice(&[0xD800, b'.' as u16, b'm' as u16, b'd' as u16]);
        let mut expected: Vec<u16> = r"C:\docs\".encode_utf16().collect();
        expected.extend_from_slice(&[0xD800, b'.' as u16, b'm' as u16, b'd' as u16]);
        assert_eq!(simplify_windows_verbatim(&surrogate), Some(expected));

        // Non-verbatim, device/volume, malformed, or unsafe verbatim paths are preserved.
        let long_path = format!(r"\\?\C:\{}", "a".repeat(257));
        assert_eq!(long_path.encode_utf16().count() - 4, 260);
        for kept in [
            r"C:\docs\README.md",
            r"\\server\share\a.md",
            r"\\?\C:",
            r"\\?\C:relative\a.md",
            r"\\?\Volume{1234}\foo",
            r"\\?\GLOBALROOT\Device\Harddisk0",
            r"\\?\UNC\server",
            r"\\?\UNC\server\",
            r"\\?\UNC\\share",
            r"\\?\UNC\.server\share",
            r"\\?\C:\docs\a\\b.md",
            r"\\?\C:\docs\.\a.md",
            r"\\?\C:\docs\..\a.md",
            r"\\?\C:\docs\sub/a.md",
            r"\\?\C:\docs\trailing.",
            r"\\?\C:\docs\trailing ",
            r"\\?\C:\docs\CON",
            r"\\?\C:\docs\NUL.txt",
            r"\\?\C:\docs\CON .txt",
            r"\\?\C:\docs\com1.md",
            r"\\?\C:\docs\LPT9",
            "\\\\?\\C:\\docs\\a\0b.md",
            long_path.as_str(),
        ] {
            assert_eq!(simp(kept), None, "{kept}");
        }
        // Exactly 259 UTF-16 code units still fits MAX_PATH (260 with NUL).
        let max_fit = format!(r"\\?\C:\{}", "a".repeat(256));
        assert!(simp(&max_fit).is_some());
    }

    #[test]
    fn reload_detection() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let t1 = t0 + Duration::from_nanos(if cfg!(windows) { 100 } else { 1 });
        assert!(!needs_reload(Some(t0), Some(t0)), "unchanged");
        assert!(needs_reload(Some(t0), Some(t1)), "modified");
        assert!(needs_reload(Some(t1), Some(t0)), "older (restored backup)");
        assert!(!needs_reload(Some(t0), None), "deleted: keep the content");
        assert!(needs_reload(None, Some(t0)), "appeared after a failed load");
        assert!(!needs_reload(None, None), "still missing");
    }

    #[test]
    fn titles() {
        assert_eq!(tab_title(Path::new("/a/b/readme.md")), "readme.md");
        assert_eq!(tab_title(Path::new("/a/b/")), "b");
        assert_eq!(tab_title(Path::new("/")), "/");
        assert_eq!(tab_title(Path::new("/a/..")), "/a/..");
        #[cfg(unix)]
        assert_eq!(
            tab_title(Path::new(OsStr::from_bytes(b"/x/caf\xe9.md"))),
            "caf\u{FFFD}.md"
        );
    }

    #[test]
    fn error_document() {
        let doc = error_doc(
            Path::new("/x/a b.md"),
            "No such file or directory (os error 2)",
        );
        assert_eq!(heading(&doc, 0), "Could not open file");
        let text = all_text(&doc);
        assert!(text.contains("/x/a b.md"), "{text}");
        assert!(text.contains("No such file or directory"), "{text}");
        assert!(matches!(doc.blocks[2], Block::Quote { .. }));
        // Markdown in the path or the error isn't a problem for the parse.
        let doc = error_doc(Path::new("/x/*a* [b](c).md"), "# not a heading");
        assert_eq!(doc.blocks.len(), 3);
    }

    #[test]
    fn tab_from_error_shows_the_error_document() {
        let tab = Tab::new(PathBuf::from("/x/gone.md"), Err(("boom".into(), None)));
        assert_eq!(tab.title.as_ref(), "gone.md");
        assert_eq!(tab.mtime, None);
        assert_eq!(heading(&tab.doc, 0), "Could not open file");
        assert_eq!(tab.list.item_count(), tab.doc.blocks.len());
    }

    fn doc_with(n: usize) -> Document {
        let src: String = (0..n).map(|i| format!("Paragraph {i}\n\n")).collect();
        let doc = markdown::parse(&src);
        assert_eq!(doc.blocks.len(), n);
        doc
    }

    #[test]
    fn replace_keeps_the_scroll_position() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        let mut tab = Tab::new(PathBuf::from("/x/a.md"), Ok((doc_with(10), Some(t0))));
        assert_eq!(tab.list.item_count(), 10);
        tab.list.scroll_to(ListOffset {
            item_ix: 4,
            offset_in_item: px(12.),
        });
        let t1 = t0 + Duration::from_secs(1);
        tab.replace(Ok((doc_with(12), Some(t1))));
        assert_eq!(tab.list.item_count(), 12);
        assert_eq!(tab.doc.blocks.len(), 12);
        assert_eq!(tab.mtime, Some(t1));
        let top = tab.list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (4, px(12.)));
    }

    #[test]
    fn replace_with_a_shorter_document_clamps_the_scroll_position() {
        let mut tab = Tab::new(PathBuf::from("/x/a.md"), Ok((doc_with(10), None)));
        tab.list.scroll_to(ListOffset {
            item_ix: 8,
            offset_in_item: px(5.),
        });
        tab.replace(Ok((doc_with(3), None)));
        let top = tab.list.logical_scroll_top();
        assert_eq!(top.item_ix, 2, "last row of the new document");
        assert_eq!(tab.list.item_count(), 3);
        // Down to nothing.
        tab.replace(Ok((doc_with(0), None)));
        assert_eq!(tab.list.item_count(), 0);
        assert_eq!(tab.list.logical_scroll_top().item_ix, 0);
    }

    #[test]
    fn key_scrolls_wait_for_rows_with_a_height() {
        // No frame has measured anything: it all waits, either way, and
        // adds up.
        let mut tab = tab_at(20, 10);
        tab.motion.wheel(60., Instant::now());
        tab.scroll_keys(-2000.);
        assert!(!tab.motion.is_active(), "a key stops the glide");
        assert_eq!(tab.scroll_rest, -2000.);
        assert_eq!(tab.list.logical_scroll_top().item_ix, 10);
        tab.scroll_keys(500.);
        assert_eq!(tab.scroll_rest, -1500.);
        assert!(tab.continue_scroll());
        assert_eq!(tab.list.logical_scroll_top().item_ix, 10);
        // A reload drops the rest.
        tab.replace(Ok((doc_with(20), None)));
        assert_eq!(tab.scroll_rest, 0.);
        assert!(!tab.continue_scroll());
        // So does a jump.
        tab.scroll_keys(60.);
        tab.scroll_to_estimate(0., 60.);
        assert_eq!(tab.scroll_rest, 0.);
    }

    #[test]
    fn replace_with_an_error() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        let mut tab = Tab::new(PathBuf::from("/x/a.md"), Ok((doc_with(2), Some(t0))));
        tab.replace(Err(("gone".into(), None)));
        assert_eq!(tab.mtime, None);
        assert_eq!(heading(&tab.doc, 0), "Could not open file");
        assert!(all_text(&tab.doc).contains("gone"));
        assert_eq!(tab.title.as_ref(), "a.md", "the title doesn't change");
    }

    #[test]
    fn parent_dir_skips_empty_and_root() {
        assert_eq!(
            parent_dir(Path::new("/a/b/readme.md")),
            Some(PathBuf::from("/a/b"))
        );
        assert_eq!(
            parent_dir(Path::new("/readme.md")),
            Some(PathBuf::from("/"))
        );
        assert_eq!(parent_dir(Path::new("readme.md")), None);
        assert_eq!(parent_dir(Path::new("/")), None);
    }

    #[test]
    fn resolve_open_directory_falls_back_in_order() {
        let dir = TempDir::new("resolve-open-dir");
        let active_dir = dir.join("active");
        let last_dir = dir.join("last");
        let cwd_dir = dir.join("cwd");
        let missing_dir = dir.join("missing");
        std::fs::create_dir(&active_dir).unwrap();
        std::fs::create_dir(&last_dir).unwrap();
        std::fs::create_dir(&cwd_dir).unwrap();

        let active_file = active_dir.join("a.md");
        let missing_file = missing_dir.join("gone.md");

        // Active tab's parent wins over last_open_dir and cwd.
        assert_eq!(
            resolve_open_directory(Some(&active_file), Some(&last_dir), Some(&cwd_dir)),
            Some(active_dir.clone())
        );
        // Missing active parent falls back to last_open_dir.
        assert_eq!(
            resolve_open_directory(Some(&missing_file), Some(&last_dir), Some(&cwd_dir)),
            Some(last_dir.clone())
        );
        // No active tab uses last_open_dir.
        assert_eq!(
            resolve_open_directory(None, Some(&last_dir), Some(&cwd_dir)),
            Some(last_dir)
        );
        // Missing last_open_dir falls back to cwd.
        assert_eq!(
            resolve_open_directory(None, Some(&missing_dir), Some(&cwd_dir)),
            Some(cwd_dir)
        );
        // Nothing exists: None.
        assert_eq!(
            resolve_open_directory(Some(&missing_file), Some(&missing_dir), Some(&missing_dir)),
            None
        );
    }

    /// A tab of `n` unmeasured rows (60 px each, by estimate) at `item_ix`.
    fn tab_at(n: usize, item_ix: usize) -> Tab {
        let tab = Tab::new(PathBuf::from("/x/a.md"), Ok((doc_with(n), None)));
        tab.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
        tab
    }

    #[test]
    fn reload_stops_motion() {
        let t0 = Instant::now();
        let mut tab = tab_at(100, 50);
        tab.motion.wheel(-300., t0);
        tab.replace(Ok((doc_with(100), None)));
        assert!(!tab.motion.is_active());
        assert_eq!(tab.list.logical_scroll_top().item_ix, 50);
    }

    #[test]
    fn scroll_to_estimate_jumps_to_the_row() {
        let mut tab = tab_at(100, 50);
        tab.scroll_to_estimate(0., 60.);
        assert_eq!(tab.list.logical_scroll_top().item_ix, 0);
        tab.scroll_to_estimate(30. * 60. + 7., 60.);
        let top = tab.list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (30, px(7.)));
    }

    #[test]
    fn unmeasured_only_with_rows() {
        assert!(tab_at(3, 0).unmeasured());
        let empty = Tab::new(PathBuf::from("/x/e.md"), Ok((markdown::parse(""), None)));
        assert_eq!(empty.list.item_count(), 0);
        assert!(!empty.unmeasured());
    }
}
