//! Block model -> GPUI elements.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    path::Path,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ClickEvent, CursorStyle, Element, ElementId, Font,
    FontFeatures, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement, InteractiveText, IntoElement, LayoutId, Length,
    ObjectFit, ParentElement, Pixels, ScrollHandle, SharedString, StatefulInteractiveElement,
    StrikethroughStyle, Style, Styled, StyledImage, StyledText, TextAlign, TextLayout, TextRun,
    UnderlineStyle, WeakEntity, Window, div, img, prelude::FluentBuilder, px, relative, size,
};

use crate::{
    graphics::{self, Kind, ShownMap},
    highlight::{Highlight, Tok},
    links::{LinkTarget, classify_link, percent_decode},
    markdown::{
        Align, BOLD, Block, CODE, Callout, Document, ITALIC, Image, LINK, Link, ListItem, RichText,
        STRIKE,
    },
    rows::{self, Row},
    selection::{self, Key, Selection},
    theme::Theme,
    viewer::Viewer,
};

#[cfg(unix)]
use crate::links::file_url;

pub const CONTENT_MAX_WIDTH: f32 = 880.;
pub const BASE_SIZE: f32 = 16.;

/// Shared horizontal scroll state for one split `Block::Code`. All chunks of
/// the same block track the same `ScrollHandle` and share a monotonic
/// `max_width` so shorter chunks never clamp away the scroll offset of wider
/// chunks.
#[derive(Clone)]
pub struct CodeScroll {
    pub handle: ScrollHandle,
    pub max_width: Rc<Cell<Pixels>>,
}

/// Per-tab cache of shared horizontal scroll handles, keyed by top-level
/// `Block::Code` index.
pub type CodeScrollMap = Rc<RefCell<HashMap<usize, CodeScroll>>>;

/// Everything a block needs to render itself. Cheap to clone.
#[derive(Clone)]
pub struct RenderCx {
    pub zoom: f32,
    pub(crate) grid: Option<GridPaint>,
    pub(crate) visual: bool,
    pub theme: Theme,
    pub ui_font: SharedString,
    pub mono_font: SharedString,
    pub base_dir: Arc<Path>,
    pub viewer: WeakEntity<Viewer>,
    pub code_scroll: CodeScrollMap,
    /// The tab's last image of each math and diagram block.
    pub shown: ShownMap,
    /// The tab's selection, if any.
    pub selection: Option<Rc<Selection>>,
    /// Where this frame draws each selectable text (see [`TextHit`]).
    pub hits: Hits,
    /// Code block currently showing the "copied" check mark in this tab.
    pub copied_code: Option<Key>,
}

/// A selectable text drawn this frame, so `viewer.rs` can find the text
/// position under the mouse.
pub struct TextHit {
    /// The text's place in the document (see [`selection::Key`]).
    pub key: Key,
    /// Where `text` starts in the text at `key`: a code chunk's offset in
    /// its code block, else 0.
    pub base: usize,
    pub text: SharedString,
    /// Laid out and positioned (prepainted) this frame.
    pub layout: TextLayout,
    /// Clickable link/footnote byte ranges within `text`.
    pub links: Vec<Range<usize>>,
}

/// The texts the current frame drew, in no particular order. The viewer
/// clears it before each frame; each text adds itself once it's positioned.
pub type Hits = Rc<RefCell<Vec<TextHit>>>;

impl RenderCx {
    fn font(&self, mono: bool, weight: FontWeight, italic: bool) -> Font {
        Font {
            family: if mono {
                self.mono_font.clone()
            } else {
                self.ui_font.clone()
            },
            features: FontFeatures::default(),
            fallbacks: None,
            weight,
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }
}

/// Per-row rendering state: element ids, the selection key of the block
/// being drawn, plus the window and app, which math blocks need to fetch
/// their images.
struct Cx<'a> {
    ix: usize,
    completed: bool,
    ids: IdGen,
    /// The `selection::Key` of the block (or table row) being drawn.
    path: Vec<u32>,
    window: &'a mut Window,
    app: &'a mut App,
}

impl Cx<'_> {
    /// Runs `f` for the child `ix` of the block being drawn.
    fn at<R>(&mut self, ix: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        self.path.push(ix as u32);
        let r = f(self);
        self.path.pop();
        r
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RowPad {
    None,
    Sm,
    Block,
}

pub(crate) fn row_frame(ix: usize, pad: RowPad, child: AnyElement) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .when(ix == 0, |d| d.pt_8())
        .child(
            div()
                .w_full()
                .max_w(px(CONTENT_MAX_WIDTH))
                .px_8()
                .when(matches!(pad, RowPad::Sm), |d| d.pb_1())
                .when(matches!(pad, RowPad::Block), |d| d.pb_4())
                .child(child),
        )
        .into_any_element()
}

pub(crate) fn row_path(row: &Row) -> Vec<usize> {
    // The selection key of what the row draws: see `selection::Key`.
    match *row {
        Row::Block(block) | Row::CodeChunk { block, .. } | Row::QuoteHeader { block } => {
            vec![block]
        }
        Row::TableHeader { block, .. } => vec![block, 0],
        Row::TableBody { block, row, .. } => vec![block, row + 1],
        Row::ListItem { block, item, .. } => vec![block, item],
        Row::QuoteBlock { block, child, .. } => vec![block, child],
    }
}

/// Renders one virtualized list row (`ix`) of `doc`.
pub fn render_row(
    doc: &Document,
    row: &Row,
    ix: usize,
    rcx: &RenderCx,
    window: &mut Window,
    app: &mut App,
    active: Option<(usize, AnyElement)>,
) -> AnyElement {
    let path = row_path(row);
    let mut c = Cx {
        ix,
        completed: false,
        ids: IdGen(ix.wrapping_mul(100_000)),
        path: path.into_iter().map(|i| i as u32).collect(),
        window,
        app,
    };
    let t = &rcx.theme;
    match row {
        Row::Block(block_ix) => row_frame(
            ix,
            RowPad::Block,
            render_block(&doc.blocks[*block_ix], rcx, &mut c, 0),
        ),
        Row::TableHeader { block, last } => {
            let Block::Table { aligns, header, .. } = &doc.blocks[*block] else {
                unreachable!("TableHeader row points to a Table block");
            };
            let el = table_row(aligns, header, true, rcx, &mut c, active)
                .border_t_1()
                .border_l_1()
                .border_r_1()
                .border_color(t.border)
                .max_w(px(table_width(&doc.blocks[*block], rcx.zoom)))
                .when(*last, |d| d.border_b_1());
            let el = table_controls(el, ix, 0, header.len(), *last, rcx);
            row_frame(ix, if *last { RowPad::Block } else { RowPad::None }, el)
        }
        Row::TableBody { block, row, last } => {
            let Block::Table { aligns, rows, .. } = &doc.blocks[*block] else {
                unreachable!("TableBody row points to a Table block");
            };
            let el = table_row(aligns, &rows[*row], false, rcx, &mut c, active)
                .border_t_1()
                .border_l_1()
                .border_r_1()
                .border_color(t.border)
                .max_w(px(table_width(&doc.blocks[*block], rcx.zoom)))
                .when(*last, |d| d.border_b_1());
            let el = table_controls(el, ix, row + 1, aligns.len(), *last, rcx);
            row_frame(ix, if *last { RowPad::Block } else { RowPad::None }, el)
        }
        Row::ListItem { block, item, last } => {
            let Block::List { start, items } = &doc.blocks[*block] else {
                unreachable!("ListItem row points to a List block");
            };
            let el = list_item_row(*start, *item, &items[*item], 0, rcx, &mut c).into_any_element();
            row_frame(ix, if *last { RowPad::Block } else { RowPad::Sm }, el)
        }
        Row::CodeChunk {
            block,
            start,
            end,
            first,
            last,
            ..
        } => {
            let Block::Code {
                lang,
                code,
                highlights,
            } = &doc.blocks[*block]
            else {
                unreachable!("CodeChunk row points to a Code block");
            };
            let scroll = code_scroll_for(*block, code, rcx, c.window);
            let sliced = rows::slice_highlights(highlights, *start..*end);
            let el = code_box(
                lang,
                &code[*start..*end],
                code,
                *start,
                &sliced,
                *first,
                *last,
                Some(&scroll),
                rcx,
                &mut c,
            )
            .into_any_element();
            row_frame(ix, if *last { RowPad::Block } else { RowPad::None }, el)
        }
        Row::QuoteHeader { block } => {
            let Block::Quote { callout, .. } = &doc.blocks[*block] else {
                unreachable!("QuoteHeader row points to a Quote block");
            };
            let callout = callout.expect("QuoteHeader requires a callout");
            let color = t.callout(callout);
            let el = div()
                .w_full()
                .border_l_4()
                .border_color(color)
                .pl_4()
                .pt_1()
                .pb_3()
                .child(quote_callout(callout, color))
                .into_any_element();
            row_frame(ix, RowPad::None, el)
        }
        Row::QuoteBlock {
            block,
            child,
            first,
            last,
        } => {
            let Block::Quote { callout, blocks } = &doc.blocks[*block] else {
                unreachable!("QuoteBlock row points to a Quote block");
            };
            let color = callout.map(|c| t.callout(c)).unwrap_or(t.accent);
            let el = div()
                .w_full()
                .when(callout.is_some(), |d| d.border_l_4().pl_4())
                .when(callout.is_none(), |d| d.border_l_2().pl(px(11.)))
                .border_color(color)
                .when(*first && callout.is_some(), |d| d.pt_1())
                .when(*last && callout.is_some(), |d| d.pb_1())
                .when(!*last, |d| d.pb_3())
                .child(render_block(&blocks[*child], rcx, &mut c, 1))
                .into_any_element();
            row_frame(ix, if *last { RowPad::Block } else { RowPad::None }, el)
        }
    }
}

pub(crate) struct IdGen(usize);
impl IdGen {
    pub(crate) fn next(&mut self) -> ElementId {
        self.0 += 1;
        ElementId::from(self.0)
    }
}

fn code_scroll_for(block: usize, code: &str, rcx: &RenderCx, window: &Window) -> CodeScroll {
    if let Some(existing) = rcx.code_scroll.borrow().get(&block) {
        return existing.clone();
    }
    let candidates = rows::widest_line_candidates(code);
    let mut max_width = px(0.);
    for (i, range) in candidates.iter().enumerate() {
        if candidates[..i].contains(range) {
            continue;
        }
        max_width = max_width.max(measure_code_line(&code[range.clone()], rcx, window));
    }
    let entry = CodeScroll {
        handle: ScrollHandle::new(),
        max_width: Rc::new(Cell::new(max_width)),
    };
    rcx.code_scroll.borrow_mut().insert(block, entry.clone());
    entry
}

fn measure_code_line(line: &str, rcx: &RenderCx, window: &Window) -> Pixels {
    if line.is_empty() {
        return px(0.);
    }
    let run = TextRun {
        len: line.len(),
        font: rcx.font(true, FontWeight::NORMAL, false),
        color: rcx.theme.fg,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(
            SharedString::from(line.to_owned()),
            px(13.5 * rcx.zoom),
            &[run],
            None,
        )
        .width
        .ceil()
}

/// Measures a code chunk's `StyledText` at its natural (unwrapped) width,
/// updates the block's shared `max_width` monotonically, and reports `max_width`
/// to Taffy so narrower chunks never clamp the shared horizontal `ScrollHandle`
/// even when an earlier chunk contains wider fallback glyphs (emoji, CJK, etc.).
///
/// A chunk laid out before a later chunk grows `max_width` in the same frame
/// keeps the older width for that frame only, and the next frame (any scroll
/// causes one) uses the grown width. GPUI clamps the shared offset at
/// prepaint, and the offset was valid for the older width, so nothing is
/// lost. The one exception is a horizontal scroll in the very frame a wider
/// chunk first appears (a diagonal trackpad swipe): it stops at the older
/// width, and scrolling again reaches the rest. Requesting another frame
/// wouldn't help, since the clamp has already happened by then (and
/// `window.refresh()` is ignored while the window draws).
struct SharedWidth {
    child: Option<AnyElement>,
    max_width: Rc<Cell<Pixels>>,
}

impl SharedWidth {
    fn new(child: AnyElement, max_width: Rc<Cell<Pixels>>) -> Self {
        Self {
            child: Some(child),
            max_width,
        }
    }
}

impl IntoElement for SharedWidth {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SharedWidth {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut child = self.child.take().unwrap();
        let child_size = child.layout_as_root(
            size(AvailableSpace::MaxContent, AvailableSpace::MinContent),
            window,
            cx,
        );
        let width = self.max_width.get().max(child_size.width);
        self.max_width.set(width);
        let mut style = Style::default();
        style.size.width = Length::Definite(width.into());
        style.min_size.width = Length::Definite(width.into());
        style.size.height = Length::Definite(child_size.height.into());
        style.flex_shrink = 0.;
        let layout_id = window.request_layout(style, None, cx);
        (layout_id, Some(child))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child.as_mut() {
            child.prepaint_at(bounds.origin, window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child.as_mut() {
            child.paint(window, cx);
        }
    }
}

pub(crate) struct CodeCopy {
    key: Key,
    code: SharedString,
    copied: bool,
    icon: Option<Arc<gpui::RenderImage>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CodeIconKey {
    copied: bool,
    dark: bool,
    scale: u32,
}

#[derive(Default)]
struct CodeIconCache(Vec<(CodeIconKey, Arc<gpui::RenderImage>)>);

impl gpui::Global for CodeIconCache {}

// Rasterize the 14x14 copy / check icon at native resolution into a tiny
// cached RenderImage rather than calling `window.paint_path` (same reason as
// `toolbar_icon_image`: avoids full-window 4x MSAA path textures on HiDPI).
fn code_copy_icon(
    copied: bool,
    theme: Theme,
    scale_factor: f32,
    cx: &mut App,
) -> Option<Arc<gpui::RenderImage>> {
    let key = CodeIconKey {
        copied,
        dark: theme.dark,
        scale: (scale_factor * 100.).round() as u32,
    };
    if let Some((_, image)) = cx
        .default_global::<CodeIconCache>()
        .0
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Some(Arc::clone(image));
    }
    let color = if copied { theme.tip } else { theme.muted };
    let image = rasterize_code_icon(copied, color, scale_factor)?;
    let evicted = {
        let cache = cx.default_global::<CodeIconCache>();
        cache.0.push((key, Arc::clone(&image)));
        const MAX_CACHED_ICONS: usize = 8;
        if cache.0.len() > MAX_CACHED_ICONS {
            Some(cache.0.remove(0).1)
        } else {
            None
        }
    };
    if let Some(old) = evicted {
        cx.drop_image(old, None);
    }
    Some(image)
}

fn rasterize_code_icon(
    copied: bool,
    color: Hsla,
    scale_factor: f32,
) -> Option<Arc<gpui::RenderImage>> {
    use resvg::tiny_skia::{
        Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
    };
    let scale = scale_factor.max(1.);
    let side = (14. * scale).ceil() as u32;
    let mut pixmap = Pixmap::new(side, side)?;
    let mut pb = PathBuilder::new();
    if copied {
        // Check mark.
        pb.move_to(2.5, 7.5);
        pb.line_to(5.5, 10.5);
        pb.line_to(11.5, 3.8);
    } else {
        // Two overlapping sheets (copy icon).
        pb.move_to(5.2, 5.2);
        pb.line_to(11.8, 5.2);
        pb.line_to(11.8, 11.8);
        pb.line_to(5.2, 11.8);
        pb.close();
        pb.move_to(3.4, 8.8);
        pb.line_to(2.2, 8.8);
        pb.line_to(2.2, 2.2);
        pb.line_to(8.8, 2.2);
        pb.line_to(8.8, 3.4);
    }
    let path = pb.finish()?;
    let c = gpui::Rgba::from(color);
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(Color::from_rgba(c.r, c.g, c.b, c.a)?);
    let stroke = Stroke {
        width: if copied { 1.6 } else { 1.3 },
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        Transform::from_scale(scale, scale),
        None,
    );
    // tiny-skia produces premultiplied RGBA; GPUI expects straight BGRA.
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for ch in &mut px[..3] {
                *ch = ((*ch as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let buffer = image::RgbaImage::from_raw(side, side, data)?;
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
        buffer,
    )])))
}

/// A code block, or the chunk of one that starts `base` bytes into its code.
#[allow(clippy::too_many_arguments)]
fn code_box(
    lang: &str,
    code: &str,
    full_code: &str,
    base: usize,
    highlights: &[Highlight],
    first: bool,
    last: bool,
    scroll: Option<&CodeScroll>,
    rcx: &RenderCx,
    c: &mut Cx,
) -> gpui::Div {
    let runs = code_runs(code, highlights, rcx);
    let (text, hit) = selectable(SharedString::from(code.to_owned()), runs, base, rcx, c);
    let inner = div()
        .whitespace_nowrap()
        .child(Selectable::new(text.into_any_element(), hit, rcx))
        .into_any_element();
    let copy = first.then(|| {
        let key = Key(c.path.clone());
        let copied = rcx.copied_code.as_ref() == Some(&key);
        let icon = code_copy_icon(copied, rcx.theme, c.window.scale_factor(), c.app);
        CodeCopy {
            key,
            code: SharedString::from(full_code.to_owned()),
            copied,
            icon,
        }
    });
    code_frame(lang, first, last, scroll, copy, rcx, c.ids.next(), inner)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn code_frame(
    lang: &str,
    first: bool,
    last: bool,
    scroll: Option<&CodeScroll>,
    copy: Option<CodeCopy>,
    rcx: &RenderCx,
    id: ElementId,
    inner: AnyElement,
) -> gpui::Div {
    let t = &rcx.theme;
    let copied = copy.as_ref().is_some_and(|c| c.copied);
    let has_copy = copy.is_some();
    let inner = match scroll {
        Some(s) => SharedWidth::new(inner, s.max_width.clone()).into_any_element(),
        None => inner,
    };
    div()
        .w_full()
        .bg(t.code_bg)
        .relative()
        .group("code-block")
        .when(first, |d| d.rounded_t_md())
        .when(last, |d| d.rounded_b_md())
        .child(
            div()
                .id(id)
                .w_full()
                .overflow_x_scroll()
                // Without this, GPUI turns a vertical wheel over a block that
                // only scrolls sideways into a sideways scroll, so the code
                // slides left/right while the page scrolls. Shift+wheel still
                // scrolls sideways: the platform layer turns it into a
                // horizontal delta.
                .map(|mut d| {
                    d.style().restrict_scroll_to_axis = Some(true);
                    d
                })
                .when_some(scroll, |d, s| d.track_scroll(&s.handle))
                .px_4()
                .when(first, |d| d.pt_4())
                .when(last, |d| d.pb_4())
                .font_family(rcx.mono_font.clone())
                .text_size(px(13.5 * rcx.zoom))
                .line_height(relative(1.5))
                .child(inner),
        )
        .when(first && !lang.is_empty(), |d| {
            d.child(
                div()
                    .absolute()
                    .top_1()
                    .right_2()
                    .text_xs()
                    .text_color(t.muted)
                    .when(copied, |d| d.opacity(0.))
                    .when(!copied && has_copy, |d| {
                        d.group_hover("code-block", |s| s.opacity(0.))
                    })
                    .child(SharedString::from(lang.to_owned())),
            )
        })
        .when_some(copy, |d, copy| {
            let viewer = rcx.viewer.clone();
            let key = copy.key;
            let code = copy.code;
            let selector = key
                .0
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join("-");
            let hover_bg = t.hover;
            d.child(
                div()
                    .absolute()
                    .top_1()
                    .right_2()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(copy.copied, |d| d.opacity(1.))
                    .when(!copy.copied, |d| {
                        d.opacity(0.).group_hover("code-block", |s| s.opacity(1.))
                    })
                    .hover(move |s| s.opacity(1.).bg(hover_bg))
                    .debug_selector(move || format!("code-copy-{selector}"))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        viewer
                            .update(cx, |v, cx| v.copy_code(key.clone(), code.clone(), cx))
                            .ok();
                    })
                    .child(div().size(px(14.)).when_some(copy.icon, |d, image| {
                        d.child(img(gpui::ImageSource::Render(image)).size(px(14.)))
                    })),
            )
        })
}

fn quote_callout(callout: Callout, color: Hsla) -> gpui::Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(format!("{callout:?}"))
}

fn list_item_row(
    start: Option<u64>,
    i: usize,
    item: &ListItem,
    depth: usize,
    rcx: &RenderCx,
    c: &mut Cx,
) -> gpui::Div {
    let t = &rcx.theme;
    let marker = match (item.checked, start) {
        (Some(done), _) => checkbox(done, t),
        (None, Some(n)) => div()
            .text_color(t.muted)
            .child(format!("{}.", n + i as u64)),
        (None, None) => div().text_color(t.muted).child(["•", "◦", "▪"][depth % 3]),
    };
    let parent = std::mem::replace(&mut c.completed, item.checked == Some(true));
    let row = div()
        .w_full()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            div()
                .flex_none()
                .min_w(px(18.))
                .flex()
                .justify_end()
                .child(marker),
        )
        .child(
            div().flex_1().min_w_0().flex().flex_col().gap_2().children(
                item.blocks
                    .iter()
                    .enumerate()
                    .map(|(j, b)| c.at(j, |c| render_block(b, rcx, c, depth + 1))),
            ),
        );
    c.completed = parent;
    row
}

// Bound the sample so a virtualized table never measures its entire body.
pub(crate) fn table_width(block: &Block, zoom: f32) -> f32 {
    let Block::Table { header, rows, .. } = block else {
        unreachable!()
    };
    let chars = header
        .iter()
        .chain(rows.iter().take(16).flatten())
        .map(|cell| cell.text.len())
        .max()
        .unwrap_or(0)
        .clamp(5, 80);
    (chars as f32 * 9. * zoom + 29.) * header.len() as f32
}

/// Only the visible rows paint a selection, even for a whole column.
#[derive(Clone)]
pub(crate) struct GridPaint {
    pub first: usize,
    pub rows: std::ops::RangeInclusive<usize>,
    pub cols: std::ops::RangeInclusive<usize>,
    pub marker: Option<(bool, usize)>,
}

fn grid_handle(ix: usize, column: Option<usize>, count: usize, rcx: &RenderCx) -> gpui::Div {
    let viewer = rcx.viewer.clone();
    let theme = rcx.theme;
    div()
        .absolute()
        .flex()
        .justify_center()
        .items_center()
        .when_some(column, |d, col| {
            d.left(relative(col as f32 / count as f32))
                .w(relative(1. / count as f32))
                .top(px(-16.))
                .h(px(16.))
        })
        .when(column.is_none(), |d| {
            d.left(px(-17.)).w(px(16.)).top_0().h_full()
        })
        .rounded_sm()
        .opacity(0.)
        .group_hover("table-row", |s| s.opacity(1.))
        .hover(|s| s.opacity(1.).bg(theme.hover))
        .cursor(CursorStyle::OpenHand)
        .child(div().flex().flex_col().gap(px(2.)).children(
            (0..if column.is_some() { 2 } else { 3 }).map(|_| {
                div().flex().gap(px(2.)).children(
                    (0..if column.is_some() { 3 } else { 2 })
                        .map(|_| div().size(px(2.)).rounded_full().bg(theme.muted)),
                )
            }),
        ))
        .debug_selector(move || match column {
            Some(col) => format!("grid-column-{ix}-{col}"),
            None => format!("grid-row-{ix}"),
        })
        .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            viewer
                .update(cx, |v, cx| v.grid_handle(ix, column, cx))
                .ok();
        })
}

fn table_controls(
    row: gpui::Div,
    ix: usize,
    row_index: usize,
    count: usize,
    last: bool,
    rcx: &RenderCx,
) -> AnyElement {
    let button = |column: bool| {
        let viewer = rcx.viewer.clone();
        div()
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .when(column, |d| d.right(px(-21.)).top_0().w(px(20.)).h_full())
            .when(!column, |d| d.bottom(px(-17.)).left_0().h(px(16.)).w_full())
            .cursor_pointer()
            .rounded_sm()
            .text_sm()
            .text_color(rcx.theme.muted)
            .opacity(0.)
            .group_hover("table-row", |s| s.opacity(1.))
            .hover(|s| s.opacity(1.).bg(rcx.theme.hover).text_color(rcx.theme.fg))
            .child("+")
            .debug_selector(move || {
                if column {
                    "add-column".into()
                } else {
                    "add-row".into()
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                viewer
                    .update(cx, |view, cx| view.extend_table(ix, column, cx))
                    .ok();
            })
    };
    row.relative()
        .group("table-row")
        .child(grid_handle(ix, None, count, rcx))
        .when(row_index == 0, |d| {
            d.children((0..count).map(|col| grid_handle(ix, Some(col), count, rcx)))
        })
        .when_some(
            rcx.grid.as_ref().filter(|g| g.first == ix - row_index),
            |d, g| {
                let t = rcx.theme;
                d.when(g.rows.contains(&ix), |d| {
                    let left = *g.cols.start();
                    let width = g.cols.end() + 1 - left;
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .h_full()
                            .left(relative(left as f32 / count as f32))
                            .w(relative(width as f32 / count as f32))
                            .bg(t.selection)
                            .border_color(t.accent)
                            .border_l_2()
                            .border_r_2()
                            .when(ix == *g.rows.start(), |d| d.border_t_2().rounded_t_sm())
                            .when(ix == *g.rows.end(), |d| d.border_b_2().rounded_b_sm()),
                    )
                })
                .when_some(g.marker, |d, (column, index)| {
                    if column {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .h_full()
                                .left(relative(index as f32 / count as f32))
                                .w(px(3.))
                                .bg(t.accent),
                        )
                    } else if index == row_index || last && index == row_index + 1 {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .w_full()
                                .h(px(3.))
                                .bg(t.accent)
                                .when(index == row_index, |d| d.top_0())
                                .when(index != row_index, |d| d.bottom_0()),
                        )
                    } else {
                        d
                    }
                })
            },
        )
        .child(button(true))
        .when(last, |d| d.child(button(false)))
        .into_any_element()
}

fn table_row(
    aligns: &[Align],
    cells: &[RichText],
    head: bool,
    rcx: &RenderCx,
    c: &mut Cx,
    mut active: Option<(usize, AnyElement)>,
) -> gpui::Div {
    let t = &rcx.theme;
    div()
        .flex()
        .flex_row()
        .w_full()
        .children(cells.iter().enumerate().map(|(i, cell)| {
            let align = match aligns.get(i) {
                Some(Align::Center) => TextAlign::Center,
                Some(Align::Right) => TextAlign::Right,
                _ => TextAlign::Left,
            };
            // A line between this cell and the one before it.
            let divider = i > 0;
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .py(px(2.))
                .min_h(px(29.))
                .when(divider, |d| d.border_l_1().border_color(t.border))
                .text_align(align)
                // A no-op outside tests (GPUI's `test-support`).
                .debug_selector(move || {
                    format!("cell-{i}-{align:?}{}", if divider { "|" } else { "" })
                })
                .cursor_text()
                .child(c.at(i, |c| {
                    if let Some((_, editor)) = active.take_if(|(col, _)| *col == i) {
                        return editor;
                    }
                    rich_text(
                        cell,
                        if head {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        },
                        t.fg,
                        rcx,
                        c,
                    )
                }))
        }))
}

pub(crate) fn heading_style(level: u8) -> (f32, FontWeight) {
    match level {
        1 => (2.0, FontWeight::BOLD),
        2 => (1.5, FontWeight::BOLD),
        3 => (1.25, FontWeight::SEMIBOLD),
        4 => (1.0, FontWeight::SEMIBOLD),
        5 => (0.875, FontWeight::SEMIBOLD),
        _ => (0.85, FontWeight::SEMIBOLD),
    }
}

fn render_block(block: &Block, rcx: &RenderCx, c: &mut Cx, depth: usize) -> AnyElement {
    let t = &rcx.theme;
    match block {
        Block::Heading { level, text, .. } => {
            let (size, weight) = heading_style(*level);
            let color = if *level >= 6 { t.muted } else { t.fg };
            div()
                // A no-op outside tests (GPUI's `test-support`).
                .debug_selector(move || format!("heading-depth-{depth}"))
                .w_full()
                .when(depth == 0, |d| d.pt(px(BASE_SIZE * 0.75)))
                .when(*level <= 2, |d| d.pb(px(9.)))
                .text_size(px(BASE_SIZE * size * rcx.zoom))
                .line_height(relative(1.25))
                .child(rich_text(text, weight, color, rcx, c))
                .into_any_element()
        }
        Block::Paragraph(text) => div()
            .w_full()
            .child(rich_text(text, FontWeight::NORMAL, t.fg, rcx, c))
            .into_any_element(),
        Block::Images(images) => div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(images.iter().map(|i| image(i, rcx, &mut c.ids)))
            .into_any_element(),
        Block::Code {
            lang,
            code,
            highlights,
        } => code_box(lang, code, code, 0, highlights, true, true, None, rcx, c).into_any_element(),
        Block::Quote { callout, blocks } => {
            let color = callout.map(|c| t.callout(c)).unwrap_or(t.accent);
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_3()
                .when(callout.is_some(), |d| d.border_l_4().pl_4())
                .when(callout.is_none(), |d| d.border_l_2().pl(px(11.)))
                .border_color(color)
                .when(callout.is_some(), |d| d.py_1())
                .when_some(*callout, |d, c| d.child(quote_callout(c, color)))
                .children(
                    blocks
                        .iter()
                        .enumerate()
                        .map(|(j, b)| c.at(j, |c| render_block(b, rcx, c, depth + 1))),
                )
                .into_any_element()
        }
        Block::List { start, items } => div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .children(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| c.at(i, |c| list_item_row(*start, i, item, depth, rcx, c))),
            )
            .into_any_element(),
        Block::Table {
            aligns,
            header,
            rows,
        } => {
            let mut el = div()
                .w_full()
                .flex()
                .flex_col()
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .child(c.at(0, |c| table_row(aligns, header, true, rcx, c, None)));
            for (i, r) in rows.iter().enumerate() {
                el = el.child(
                    c.at(i + 1, |c| table_row(aligns, r, false, rcx, c, None))
                        .border_t_1()
                        .border_color(t.border),
                );
            }
            el.into_any_element()
        }
        Block::Footnote { label, blocks } => div()
            .w_full()
            .flex()
            .gap_2()
            .text_size(px(14. * rcx.zoom))
            .text_color(t.muted)
            .child(div().flex_none().child(format!("[{label}]")))
            .child(
                div()
                    // `min_w_0` lets wide content (code, tables, long
                    // words) shrink to the column, as in `list_item_row`.
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    // A no-op outside tests (GPUI's `test-support`).
                    .debug_selector(|| "footnote-body".into())
                    .children(
                        blocks
                            .iter()
                            .enumerate()
                            .map(|(j, b)| c.at(j, |c| render_block(b, rcx, c, depth + 1))),
                    ),
            )
            .into_any_element(),
        Block::Math(tex) => graphics::element(Kind::Math, tex, rcx, &mut c.ids, c.window, c.app),
        Block::Mermaid(src) => {
            graphics::element(Kind::Mermaid, src, rcx, &mut c.ids, c.window, c.app)
        }
        Block::Rule => div()
            .w_full()
            .my_2()
            .h(px(2.))
            .bg(t.border)
            .into_any_element(),
    }
}

/// The runs that color a code block's text with the highlights computed at
/// parse time.
pub(crate) fn code_runs(code: &str, highlights: &[Highlight], rcx: &RenderCx) -> Vec<TextRun> {
    let t = &rcx.theme;
    let run = |len, color, italic| TextRun {
        len,
        font: rcx.font(true, FontWeight::NORMAL, italic),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::with_capacity(highlights.len() * 2 + 1);
    let mut pos = 0;
    for h in highlights {
        if h.range.start > pos {
            runs.push(run(h.range.start - pos, t.fg, false));
        }
        runs.push(run(h.range.len(), t.token(h.tok), h.tok == Tok::Comment));
        pos = h.range.end;
    }
    if pos < code.len() {
        runs.push(run(code.len() - pos, t.fg, false));
    }
    runs
}

/// `text` styled with `runs`, its selected part highlighted, and the record
/// that lets the mouse select in it. `text` is the block's at `c.path`, or
/// the part of it that starts `base` bytes in.
fn selectable(
    text: SharedString,
    runs: Vec<TextRun>,
    base: usize,
    rcx: &RenderCx,
    c: &Cx,
) -> (StyledText, TextHit) {
    let key = Key(c.path.clone());
    let runs = selected_runs(
        runs,
        &text,
        &key,
        base,
        rcx.selection.as_deref(),
        rcx.theme.selection,
    );
    let mut runs = runs;
    if rcx.visual
        && let Some(view) = rcx.viewer.upgrade()
    {
        for r in view.read(c.app).visual_ranges(c.ix, &key) {
            let clip = |i: usize| selection::floor_boundary(&text, i.min(text.len()));
            runs = highlight_runs(runs, clip(r.start)..clip(r.end), rcx.theme.selection);
        }
    }
    let styled = StyledText::new(text.clone()).with_runs(runs);
    let hit = TextHit {
        key,
        base,
        text,
        layout: styled.layout().clone(),
        links: Vec::new(),
    };
    (styled, hit)
}

/// The runs of `text` (the text at `key`, or the part of it from `base`)
/// with the part `sel` covers on the `bg` background.
fn selected_runs(
    runs: Vec<TextRun>,
    text: &str,
    key: &Key,
    base: usize,
    sel: Option<&Selection>,
    bg: Hsla,
) -> Vec<TextRun> {
    match sel.and_then(|s| s.range_in(key, base..base + text.len())) {
        Some(r) => highlight_runs(
            runs,
            selection::floor_boundary(text, r.start - base)
                ..selection::floor_boundary(text, r.end - base),
            bg,
        ),
        None => runs,
    }
}

/// `runs` split where `range` starts and ends, with the runs inside it on
/// the `bg` background.
pub(crate) fn highlight_runs(runs: Vec<TextRun>, range: Range<usize>, bg: Hsla) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut pos = 0;
    for run in runs {
        let end = pos + run.len;
        let cuts = [
            pos,
            range.start.clamp(pos, end),
            range.end.clamp(pos, end),
            end,
        ];
        for w in cuts.windows(2) {
            if w[0] < w[1] {
                let mut part = run.clone();
                part.len = w[1] - w[0];
                if range.start <= w[0] && w[1] <= range.end {
                    part.background_color = Some(bg);
                }
                out.push(part);
            }
        }
        pos = end;
    }
    out
}

/// A selectable text: records where it's drawn this frame in the tab's
/// [`Hits`] and shows a text cursor over it. Links inside keep their hand.
struct Selectable {
    child: AnyElement,
    hit: Option<TextHit>,
    hits: Hits,
}

impl Selectable {
    fn new(child: AnyElement, hit: TextHit, rcx: &RenderCx) -> Self {
        Self {
            child,
            hit: Some(hit),
            hits: rcx.hits.clone(),
        }
    }
}

impl IntoElement for Selectable {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Selectable {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        // Before the child's, so a link's hitbox is on top of it.
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        // Only now does the text layout know where it is. Rows that the
        // list only measures never get here.
        if let Some(hit) = self.hit.take() {
            self.hits.borrow_mut().push(hit);
        }
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Before the child paints, so a link's pointing hand wins.
        window.set_cursor_style(CursorStyle::IBeam, hitbox);
        self.child.paint(window, cx);
    }
}

pub(crate) fn checkbox(done: bool, t: &Theme) -> gpui::Div {
    // Line box of the surrounding text so the box sits on the first line.
    div().h(px(BASE_SIZE * 1.6)).flex().items_center().child(
        div()
            .size(px(14.))
            .rounded_sm()
            .border_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.))
            .line_height(px(14.))
            .when(done, |d| {
                d.bg(t.accent)
                    .border_color(t.accent)
                    .text_color(t.bg)
                    .child("✓")
            })
            .when(!done, |d| d.border_color(t.muted)),
    )
}

fn image(i: &Image, rcx: &RenderCx, ids: &mut IdGen) -> AnyElement {
    let t = rcx.theme;
    let alt: SharedString = if i.alt.is_empty() {
        i.url.clone().into()
    } else {
        i.alt.clone().into()
    };
    // `[![alt](img)](dest)`: a click follows `dest` like a text link.
    let follow = i.link.clone().map(|url| {
        let viewer = rcx.viewer.clone();
        let base = rcx.base_dir.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            open_link(&viewer, &base, &url, window, cx)
        }
    });
    if image_is_link(&i.url) {
        // Unsupported URI schemes remain clickable: they open the link
        // around them, or else the image's own URL.
        let el = div()
            .id(ids.next())
            .text_color(t.link)
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(format!("[image: {alt}]"));
        return match follow {
            Some(follow) => el.on_click(follow),
            None => {
                let url = i.url.clone();
                el.on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url);
                })
            }
        }
        .into_any_element();
    }
    let muted = t.muted;
    img(image_source(&i.url, &rcx.base_dir))
        // GPUI keeps an animated image's current frame (and requests the
        // next one) only for an `img` with an id: without it, GIFs and
        // WebPs stay on their first frame.
        .id(ids.next())
        .max_w_full()
        .object_fit(ObjectFit::ScaleDown)
        .with_fallback(move || {
            div()
                .text_color(muted)
                .child(format!("[image: {alt}]"))
                .into_any_element()
        })
        .when_some(follow, |el, follow| {
            el.cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(follow)
        })
        .into_any_element()
}

fn rich_text(
    rt: &RichText,
    weight: FontWeight,
    color: Hsla,
    rcx: &RenderCx,
    c: &mut Cx,
) -> AnyElement {
    let t = &rcx.theme;
    let color = if c.completed { t.muted } else { color };
    let mut runs = Vec::with_capacity(rt.spans.len() + 1);
    let mut pos = 0;
    let plain = |len| TextRun {
        len,
        font: rcx.font(false, weight, false),
        color,
        background_color: None,
        underline: None,
        strikethrough: c.completed.then_some(StrikethroughStyle {
            thickness: px(1.),
            color: Some(color),
        }),
    };
    for s in &rt.spans {
        if s.range.start > pos {
            runs.push(plain(s.range.start - pos));
        }
        let st = s.style;
        let link = st & LINK != 0;
        let fg = if link { t.link } else { color };
        runs.push(TextRun {
            len: s.range.len(),
            font: rcx.font(
                st & CODE != 0,
                if st & BOLD != 0 {
                    FontWeight::BOLD
                } else {
                    weight
                },
                st & ITALIC != 0,
            ),
            color: fg,
            background_color: (st & CODE != 0).then_some(t.code_bg),
            underline: link.then_some(UnderlineStyle {
                thickness: px(1.),
                color: Some(fg.opacity(0.5)),
                wavy: false,
            }),
            strikethrough: (c.completed || st & STRIKE != 0).then_some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(fg),
            }),
        });
        pos = s.range.end;
    }
    if pos < rt.text.len() {
        runs.push(plain(rt.text.len() - pos));
    }

    let (styled, mut hit) = selectable(SharedString::from(rt.text.clone()), runs, 0, rcx, c);
    if rt.links.is_empty() {
        return Selectable::new(styled.into_any_element(), hit, rcx).into_any_element();
    }
    let (ranges, link_ids) = rt.link_ranges();
    hit.links = ranges.clone();
    let links = rt.links.clone();
    let viewer = rcx.viewer.clone();
    let base = rcx.base_dir.clone();
    let text =
        InteractiveText::new(c.ids.next(), styled).on_click(ranges, move |ix, window, cx| {
            // Dragging across a link to select text doesn't follow it.
            if viewer.upgrade().is_some_and(|v| v.read(cx).has_selection()) {
                return;
            }
            if let Some(link) = link_ids.get(ix).and_then(|i| links.get(*i as usize)) {
                cx.stop_propagation();
                follow_link(&viewer, &base, link, window, cx);
            }
        });
    Selectable::new(text.into_any_element(), hit, rcx).into_any_element()
}

/// What clicking a span with `link` does: a URL is routed by
/// [`open_link`], a footnote reference scrolls to its definition.
pub(crate) fn follow_link(
    viewer: &WeakEntity<Viewer>,
    base: &Path,
    link: &Link,
    window: &mut Window,
    cx: &mut App,
) {
    match link {
        Link::Url(url) => open_link(viewer, base, url, window, cx),
        Link::Footnote(label) => {
            viewer
                .update(cx, |v, cx| v.scroll_to_footnote(label, cx))
                .ok();
        }
    }
}

pub(crate) fn open_link(
    viewer: &WeakEntity<Viewer>,
    base: &Path,
    url: &str,
    _: &mut Window,
    cx: &mut App,
) {
    match classify_link(base, url) {
        LinkTarget::Anchor(anchor) => {
            viewer
                .update(cx, |v, cx| v.scroll_to_anchor(None, &anchor, cx))
                .ok();
        }
        LinkTarget::External(url) => cx.open_url(&url),
        LinkTarget::Markdown { path, anchor } => {
            viewer
                .update(cx, |v, cx| {
                    v.open_paths(vec![path.clone()], cx);
                    if let Some(a) = anchor {
                        v.scroll_to_anchor(Some(&path), &a, cx);
                    }
                })
                .ok();
        }
        LinkTarget::File(path) => {
            #[cfg(windows)]
            crate::platform::ipc::open_file(&path);
            #[cfg(unix)]
            cx.open_url(&file_url(&path));
        }
    }
}

/// `url` after its `scheme` (such as `"https://"`), matched ASCII
/// case-insensitively, as RFC 3986 says schemes are.
fn after_scheme<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    let n = scheme.len();
    (url.len() >= n && url.as_bytes()[..n].eq_ignore_ascii_case(scheme.as_bytes()))
        .then(|| &url[n..])
}

/// An HTTP(S) URL with its scheme lowercased, so `HTTPS://x` and
/// `https://x` share one cache entry.
fn http_url(url: &str) -> Option<String> {
    ["https://", "http://"]
        .into_iter()
        .find_map(|scheme| after_scheme(url, scheme).map(|rest| format!("{scheme}{rest}")))
}

fn has_authority_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once("://") else {
        return false;
    };
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn image_is_link(url: &str) -> bool {
    (has_authority_scheme(url) && http_url(url).is_none()) || after_scheme(url, "data:").is_some()
}

fn image_source(url: &str, base_dir: &Path) -> gpui::ImageSource {
    if let Some(url) = http_url(url) {
        gpui::SharedUri::from(url).into()
    } else {
        // A `#fragment` or `?query` isn't part of a local file's name
        // (`logo.png#gh-dark-mode-only`, `fig.svg?raw=true`); an escaped
        // `%23` or `%3F` is. Same as `links::classify_link`.
        let path = url.split(['#', '?']).next().unwrap_or(url);
        base_dir.join(percent_decode(path)).into()
    }
}

/// Adds the local image files `blocks` show to `out`, nested ones included,
/// as the resources GPUI caches them under (see `image`).
pub fn local_images(blocks: &[Block], base_dir: &Path, out: &mut Vec<gpui::Resource>) {
    for block in blocks {
        match block {
            Block::Images(images) => {
                for i in images.iter().filter(|i| !image_is_link(&i.url)) {
                    if let gpui::ImageSource::Resource(r @ gpui::Resource::Path(_)) =
                        image_source(&i.url, base_dir)
                    {
                        out.push(r);
                    }
                }
            }
            Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
                local_images(blocks, base_dir, out)
            }
            Block::List { items, .. } => {
                for item in items {
                    local_images(&item.blocks, base_dir, out);
                }
            }
            // Table cells and headings hold text only.
            Block::Heading { .. }
            | Block::Paragraph(_)
            | Block::Code { .. }
            | Block::Table { .. }
            | Block::Math(_)
            | Block::Mermaid(_)
            | Block::Rule => {}
        }
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn unsupported_image_schemes_stay_links() {
        for url in [
            "ftp://example.com/a.png",
            "FTP://example.com/a.png",
            "data:image/png;base64,abc",
            "DATA:image/png;base64,abc",
            "Data:image/png;base64,abc",
        ] {
            assert!(image_is_link(url), "{url}");
        }
        // Schemes are case-insensitive (RFC 3986).
        for url in [
            "http://example.com/a.png",
            "https://example.com/a.png",
            "HTTP://example.com/a.png",
            "HTTPS://example.com/a.png",
            "Https://example.com/a.png",
            "a.png",
            "data.png",
            "https.png",
            "fig.svg?source=https://example.com",
            "fig.svg#https://example.com",
            "dir/foo://bar.png",
        ] {
            assert!(!image_is_link(url), "{url}");
        }
    }

    #[test]
    fn remote_images_use_uri_resources_and_preserve_escaping() {
        for url in [
            "http://example.com/a.png",
            "https://example.com/a%20b.svg?q=x%23y",
        ] {
            assert!(matches!(image_source(url, Path::new("/docs")),
                gpui::ImageSource::Resource(gpui::Resource::Uri(uri)) if uri.as_ref() == url));
        }
        // An uppercase scheme is lowercased, so both spellings share one
        // cache entry; the rest of the URL is kept as is.
        for (url, expected) in [
            ("HTTPS://Example.com/A.png", "https://Example.com/A.png"),
            ("Http://example.com/a.png#x", "http://example.com/a.png#x"),
        ] {
            assert!(
                matches!(image_source(url, Path::new("/docs")),
                gpui::ImageSource::Resource(gpui::Resource::Uri(uri)) if uri.as_ref() == expected),
                "{url}"
            );
        }
    }

    #[test]
    fn local_images_resolve_against_document_directory() {
        for (url, expected) in [
            ("a%20b.png", "/docs/a b.png"),
            ("/tmp/a.png", "/tmp/a.png"),
            // A `#fragment` or `?query` isn't part of the file name (as in
            // GitHub's `#gh-dark-mode-only`), but an escaped `#` or `?` is.
            ("logo-dark.png#gh-dark-mode-only", "/docs/logo-dark.png"),
            ("fig.svg?raw=true", "/docs/fig.svg"),
            ("a%20b.svg?raw=true#top", "/docs/a b.svg"),
            ("a%23b.png", "/docs/a#b.png"),
            ("a%3Fb.png#x?y", "/docs/a?b.png"),
            ("fig.svg?source=https://example.com", "/docs/fig.svg"),
            ("fig.svg#https://example.com", "/docs/fig.svg"),
        ] {
            assert!(
                matches!(image_source(url, Path::new("/docs")),
                gpui::ImageSource::Resource(gpui::Resource::Path(path)) if path.as_ref() == Path::new(expected)),
                "{url}"
            );
        }
    }

    #[test]
    fn local_images_lists_local_files_at_any_depth() {
        let doc = crate::markdown::parse(
            "# T\n\n![a](a.png) ![r](https://x.org/r.png) ![f](ftp://x.org/f.png) ![d](data:image/png;base64,x)\n\n\
             > ![q](q%20x.png)\n>\n> > ![qq](/abs/qq.png)\n\n\
             - item\n\n  ![l](l.png)\n\n  - ![ll](ll.png)\n\n\
             Note[^1].\n\n[^1]: ![n](n.png)\n\n\
             | ![t](t.png) |\n|---|\n\n\
             ![a again](a.png)\n",
        );
        let base = Path::new("/docs");
        let mut out = Vec::new();
        local_images(&doc.blocks, base, &mut out);
        let paths: Vec<std::path::PathBuf> = out
            .iter()
            .map(|r| match r {
                gpui::Resource::Path(p) => p.to_path_buf(),
                other => panic!("not a path: {other:?}"),
            })
            .collect();
        assert_eq!(
            paths,
            [
                base.join("a.png"),
                base.join("q x.png"),
                std::path::PathBuf::from("/abs/qq.png"),
                base.join("l.png"),
                base.join("ll.png"),
                base.join("n.png"),
                base.join("a.png"),
            ]
        );
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    use crate::selection::Pos;

    /// Runs of the given lengths, each in its own color so a split shows.
    fn runs(lens: &[usize]) -> Vec<TextRun> {
        lens.iter()
            .enumerate()
            .map(|(i, &len)| TextRun {
                len,
                font: gpui::font("Test"),
                color: gpui::hsla(i as f32 / 10., 0.5, 0.5, 1.),
                background_color: (i == 1).then(gpui::black),
                underline: None,
                strikethrough: None,
            })
            .collect()
    }

    /// Each run as (length, original run index by color, highlighted).
    fn shape(runs: &[TextRun], bg: Hsla) -> Vec<(usize, usize, bool)> {
        runs.iter()
            .map(|r| {
                (
                    r.len,
                    (r.color.h * 10.).round() as usize,
                    r.background_color == Some(bg),
                )
            })
            .collect()
    }

    #[test]
    fn highlight_runs_splits_at_the_selection_and_keeps_styles() {
        let bg = gpui::red();
        // Inside one run, across runs, at run edges, and covering all.
        let got = highlight_runs(runs(&[4, 3, 5]), 1..3, bg);
        assert_eq!(
            shape(&got, bg),
            [
                (1, 0, false),
                (2, 0, true),
                (1, 0, false),
                (3, 1, false),
                (5, 2, false)
            ]
        );
        let got = highlight_runs(runs(&[4, 3, 5]), 2..9, bg);
        assert_eq!(
            shape(&got, bg),
            [
                (2, 0, false),
                (2, 0, true),
                (3, 1, true),
                (2, 2, true),
                (3, 2, false)
            ]
        );
        let got = highlight_runs(runs(&[4, 3, 5]), 4..7, bg);
        assert_eq!(
            shape(&got, bg),
            [(4, 0, false), (3, 1, true), (5, 2, false)]
        );
        let got = highlight_runs(runs(&[4, 3, 5]), 0..12, bg);
        assert_eq!(shape(&got, bg), [(4, 0, true), (3, 1, true), (5, 2, true)]);
        // Inline code's own background is kept outside the selection.
        let got = highlight_runs(runs(&[4, 3, 5]), 0..2, bg);
        assert_eq!(got[2].background_color, Some(gpui::black()));
    }

    #[test]
    fn selected_runs_highlight_the_selected_part_of_a_chunk() {
        let bg = gpui::red();
        let key = Key(vec![3]);
        let at = |offset| Pos {
            key: key.clone(),
            offset,
        };
        // A code chunk 10 bytes into its block, selected from 12 to 15.
        let sel = Selection {
            anchor: at(12),
            head: at(15),
        };
        let text = "abcdefgh";
        let got = selected_runs(runs(&[8]), text, &key, 10, Some(&sel), bg);
        assert_eq!(
            shape(&got, bg),
            [(2, 0, false), (3, 0, true), (3, 0, false)]
        );
        // A selection reaching past the chunk stops at its end.
        let sel = Selection {
            anchor: at(4),
            head: at(30),
        };
        let got = selected_runs(runs(&[8]), text, &key, 10, Some(&sel), bg);
        assert_eq!(shape(&got, bg), [(8, 0, true)]);
        // Nothing selected here, or no selection: the runs as they were.
        let got = selected_runs(runs(&[8]), text, &key, 30, Some(&sel), bg);
        assert_eq!(shape(&got, bg), [(8, 0, false)]);
        let got = selected_runs(runs(&[8]), text, &Key(vec![4]), 10, Some(&sel), bg);
        assert_eq!(shape(&got, bg), [(8, 0, false)]);
        assert_eq!(
            shape(&selected_runs(runs(&[8]), text, &key, 10, None, bg), bg),
            [(8, 0, false)]
        );
        // Never inside a character: "é" is bytes 1..3.
        let sel = Selection {
            anchor: at(2),
            head: at(3),
        };
        let got = selected_runs(runs(&[4]), "aéb", &key, 0, Some(&sel), bg);
        assert_eq!(
            shape(&got, bg),
            [(1, 0, false), (2, 0, true), (1, 0, false)]
        );
    }

    #[test]
    fn code_copy_icons_rasterize_for_both_states_and_scales() {
        for theme in [Theme::light(), Theme::dark()] {
            for copied in [false, true] {
                let color = if copied { theme.tip } else { theme.muted };
                for scale in [1.0, 2.0] {
                    let image = rasterize_code_icon(copied, color, scale).expect("icon rasterizes");
                    let bytes = image.as_bytes(0).expect("icon has pixels");
                    assert!(bytes.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
                }
            }
        }
    }
}
