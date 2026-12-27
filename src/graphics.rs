//! Display math and Mermaid diagrams, rendered to images in the background.
//!
//! Display math is typeset with RaTeX (a Rust port of KaTeX) into an SVG made
//! only of paths; Mermaid diagrams are laid out by merman (the Rust Mermaid
//! implementation Zed uses) into an SVG. Either SVG is rasterized with resvg
//! at the window's scale factor and shown with `img()`. All of that runs on
//! GPUI's background executor the first time the block becomes visible, so it
//! never delays startup or a frame: the block shows a placeholder meanwhile.
//!
//! Results live in a global LRU cache keyed by source, theme, scale and
//! Mermaid font, so scrolling back, switching tabs or reloading an unchanged
//! file is free.
//! When an edited block's new image is still rendering, the block keeps
//! showing its previous image (see [`Shown`]), so a live reload doesn't
//! flash a placeholder or move the page.

use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{Hash, Hasher},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex},
};

use gpui::{
    AnyElement, App, Global, Hsla, ImageSource, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderImage, Rgba, SharedString, Size, StatefulInteractiveElement, Styled, Window, div,
    img, px, size,
};
use resvg::{tiny_skia, usvg};

use crate::{
    markdown::{Block, Document},
    render::{BASE_SIZE, CONTENT_MAX_WIDTH, RenderCx},
    theme::Theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Math,
    Mermaid,
}

/// What to render. Everything that changes the pixels is part of the key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    kind: Kind,
    source: Arc<str>,
    dark: bool,
    /// Device scale including magnification, in hundredths.
    scale: u32,
    /// UI font family for Mermaid diagrams; empty for display math, which uses
    /// embedded KaTeX fonts.
    font: SharedString,
}

fn cache_key(kind: Kind, source: &Arc<str>, dark: bool, scale: u32, ui_font: &SharedString) -> Key {
    Key {
        kind,
        source: source.clone(),
        dark,
        scale,
        font: match kind {
            Kind::Math => SharedString::default(),
            Kind::Mermaid => ui_font.clone(),
        },
    }
}

struct Graphic {
    image: Arc<RenderImage>,
    /// Size in logical pixels.
    size: Size<Pixels>,
}

enum Slot {
    Pending,
    Ready { graphic: Arc<Graphic>, used: u64 },
    Failed(SharedString),
}

/// Upper bound for the pixel data kept in the cache. Live-reloading a file
/// while editing a formula creates a new image per save, so old ones must go.
const CACHE_BYTES: usize = 128 << 20;
/// Largest raster side, in device pixels.
const MAX_SIDE: f32 = 4096.;

struct Cache {
    slots: HashMap<Key, Slot>,
    bytes: usize,
    clock: u64,
    /// [`CACHE_BYTES`], or less in tests.
    budget: usize,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            slots: HashMap::default(),
            bytes: 0,
            clock: 0,
            budget: CACHE_BYTES,
        }
    }
}

impl Global for Cache {}

/// What [`Cache::lookup`] found.
enum Lookup {
    Ready(Arc<Graphic>),
    Failed(SharedString),
    /// Being rendered.
    Pending,
    /// Wasn't cached: it's now marked pending, and the caller must render it.
    Missing,
}

impl Cache {
    /// Looks `key` up and marks it as just used.
    fn lookup(&mut self, key: &Key) -> Lookup {
        self.clock += 1;
        let clock = self.clock;
        match self.slots.get_mut(key) {
            Some(Slot::Ready { graphic, used }) => {
                *used = clock;
                Lookup::Ready(graphic.clone())
            }
            Some(Slot::Failed(e)) => Lookup::Failed(e.clone()),
            Some(Slot::Pending) => Lookup::Pending,
            None => {
                self.slots.insert(key.clone(), Slot::Pending);
                Lookup::Missing
            }
        }
    }

    /// The image for `key` if it's rendered and still cached, marked as just
    /// used. Unlike [`Self::lookup`], it never starts a render.
    fn ready(&mut self, key: &Key) -> Option<Arc<Graphic>> {
        self.clock += 1;
        match self.slots.get_mut(key) {
            Some(Slot::Ready { graphic, used }) => {
                *used = self.clock;
                Some(graphic.clone())
            }
            _ => None,
        }
    }

    /// Stores a finished render and returns the images evicted to stay under
    /// the memory budget (their GPU textures must be dropped too). The image
    /// just stored is never evicted, even if it alone exceeds the budget.
    fn finish(&mut self, key: Key, result: Result<Graphic, String>) -> Vec<Arc<RenderImage>> {
        self.clock += 1;
        let slot = match result {
            Ok(g) => {
                self.bytes += bytes(&g.image);
                Slot::Ready {
                    graphic: Arc::new(g),
                    used: self.clock,
                }
            }
            Err(e) => Slot::Failed(e.into()),
        };
        self.slots.insert(key.clone(), slot);

        let mut evicted = Vec::new();
        while self.bytes > self.budget {
            let oldest = self
                .slots
                .iter()
                .filter(|(k, _)| **k != key)
                .filter_map(|(k, s)| match s {
                    Slot::Ready { used, .. } => Some((*used, k)),
                    _ => None,
                })
                .min_by_key(|(used, _)| *used)
                .map(|(_, k)| k.clone());
            let Some(k) = oldest else { break };
            if let Some(Slot::Ready { graphic, .. }) = self.slots.remove(&k) {
                self.bytes -= bytes(&graphic.image);
                evicted.push(graphic.image.clone());
            }
        }
        evicted
    }

    fn has_pending(&self, kind: Option<Kind>) -> bool {
        self.slots.iter().any(|(k, slot)| {
            matches!(slot, Slot::Pending) && kind.is_none_or(|want| k.kind == want)
        })
    }
}

fn bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, |b| b.len())
}

/// A math or diagram block of a tab's document, by identity: its source
/// `Arc`, compared by address. Holding the `Arc` keeps that address from
/// being reused by another block while the entry exists.
#[derive(Clone)]
struct BlockId(Arc<str>);

impl PartialEq for BlockId {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for BlockId {}

impl Hash for BlockId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).cast::<u8>().hash(state);
    }
}

/// The image each math or diagram block of a tab showed last, as its cache
/// key. While an edited block's new image renders, the block shows that one
/// instead of a placeholder, at its size, so the page doesn't jump.
///
/// It holds keys, not images: the [`Cache`] stays the only owner of the
/// pixels and GPU textures. A previous image is shown only while it's still
/// cached (it's then marked as used, so it's the last to go); once evicted,
/// its texture has been dropped and the block shows the placeholder, so an
/// evicted image is never drawn (which would upload its texture again,
/// with nothing left to drop it). Memory stays within the cache budget
/// however often a file is reloaded, and closing a tab just drops this.
#[derive(Default)]
pub struct Shown {
    images: HashMap<BlockId, Key>,
}

/// A tab's [`Shown`], shared with its [`RenderCx`].
pub type ShownMap = Rc<RefCell<Shown>>;

impl Shown {
    /// After a reload: what each block of `old` showed now belongs to the
    /// block of `new` that replaces it. Unchanged blocks (same kind and
    /// source) are matched in document order first — at both ends, then by
    /// longest common subsequence in between — and each remaining gap between
    /// unchanged blocks is paired one to one when both sides have as many
    /// (of the same kind). Otherwise it's unclear which edited block is
    /// which, and inserted or ambiguous blocks start over with a placeholder.
    pub fn carry_over(&mut self, old: &Document, new: &Document) {
        let (old, new) = (graphics_in(&old.blocks), graphics_in(&new.blocks));
        let mut next = Self::default();
        for (o, n) in pair_up(&old, &new) {
            if let Some(key) = self.images.get(&BlockId(old[o].1.clone())) {
                next.images.insert(BlockId(new[n].1.clone()), key.clone());
            }
        }
        *self = next;
    }
}

/// The math and diagram blocks of `blocks`, in document order, nested ones
/// included.
fn graphics_in(blocks: &[Block]) -> Vec<(Kind, &Arc<str>)> {
    fn walk<'a>(blocks: &'a [Block], out: &mut Vec<(Kind, &'a Arc<str>)>) {
        for b in blocks {
            match b {
                Block::Math(s) => out.push((Kind::Math, s)),
                Block::Mermaid(s) => out.push((Kind::Mermaid, s)),
                Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => walk(blocks, out),
                Block::List { items, .. } => {
                    for item in items {
                        walk(&item.blocks, out);
                    }
                }
                Block::Heading { .. }
                | Block::Paragraph(_)
                | Block::Images(_)
                | Block::Code { .. }
                | Block::Table { .. }
                | Block::Rule => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut out);
    out
}

/// Maximum DP table cells for matching unchanged middle blocks in [`pair_up`].
/// Larger middle spans only match the unchanged prefix and suffix.
const MAX_PAIR_DIFF_CELLS: usize = 65_536;

/// Which block of `old` each block of `new` replaces, as index pairs (see
/// [`Shown::carry_over`]). Only blocks of the same kind are paired.
fn pair_up(old: &[(Kind, &Arc<str>)], new: &[(Kind, &Arc<str>)]) -> Vec<(usize, usize)> {
    let same = |o: usize, n: usize| old[o].0 == new[n].0 && old[o].1 == new[n].1;
    let shorter = old.len().min(new.len());
    let start = (0..shorter).take_while(|&i| same(i, i)).count();
    let end = (0..shorter - start)
        .take_while(|&i| same(old.len() - 1 - i, new.len() - 1 - i))
        .count();
    let mut pairs: Vec<(usize, usize)> = (0..start).map(|i| (i, i)).collect();
    let old_end = old.len() - end;
    let new_end = new.len() - end;
    let m = old_end - start;
    let n = new_end - start;
    if (m + 1).saturating_mul(n + 1) <= MAX_PAIR_DIFF_CELLS {
        let mut dp = vec![vec![0u32; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i][j] = if same(start + i, start + j) {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let mut anchors = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < m && j < n {
            if same(start + i, start + j) {
                anchors.push((start + i, start + j));
                i += 1;
                j += 1;
            } else if dp[i][j] == dp[i + 1][j] {
                i += 1;
            } else {
                j += 1;
            }
        }
        let mut prev_o = start;
        let mut prev_n = start;
        for (ao, an) in anchors
            .into_iter()
            .chain(std::iter::once((old_end, new_end)))
        {
            if ao - prev_o == an - prev_n {
                pairs.extend(
                    (0..ao - prev_o)
                        .filter(|&k| old[prev_o + k].0 == new[prev_n + k].0)
                        .map(|k| (prev_o + k, prev_n + k)),
                );
            }
            if ao < old_end {
                pairs.push((ao, an));
            }
            prev_o = ao + 1;
            prev_n = an + 1;
        }
    }
    pairs.extend((0..end).map(|i| (old.len() - 1 - i, new.len() - 1 - i)));
    pairs
}

/// What a block shows.
enum Show {
    Image(Arc<Graphic>),
    Placeholder,
    Error(SharedString),
}

/// What `block` shows for `key`, and whether `key` must be rendered now.
/// While it renders, the block keeps its previous image if that's still
/// cached and was drawn for the same theme: an image in the other theme's
/// colors could be unreadable (dark text on the dark background), whereas
/// one at another scale factor only looks a little blurry for a moment.
fn show(cache: &mut Cache, shown: &mut Shown, block: &Arc<str>, key: &Key) -> (Show, bool) {
    let id = BlockId(block.clone());
    let render = match cache.lookup(key) {
        Lookup::Ready(graphic) => {
            shown.images.insert(id, key.clone());
            return (Show::Image(graphic), false);
        }
        Lookup::Failed(e) => {
            // The edited source is broken: say so rather than keep showing
            // what it used to be.
            shown.images.remove(&id);
            return (Show::Error(e), false);
        }
        Lookup::Pending => false,
        Lookup::Missing => true,
    };
    let previous = shown
        .images
        .get(&id)
        .filter(|k| k.dark == key.dark)
        .and_then(|k| cache.ready(k));
    (previous.map_or(Show::Placeholder, Show::Image), render)
}

fn raster_scale(window_scale: f32, zoom: f32) -> u32 {
    (window_scale * zoom.max(1.) * 100.).round() as u32
}

/// The element for a math or diagram block: the rendered image when it's
/// ready, the block's previous image or else a placeholder while it renders,
/// or the source with an error message if it can't be rendered.
pub fn element(
    kind: Kind,
    source: &Arc<str>,
    rcx: &RenderCx,
    ids: &mut crate::render::IdGen,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = cache_key(
        kind,
        source,
        rcx.theme.dark,
        raster_scale(window.scale_factor(), rcx.zoom),
        &rcx.ui_font,
    );
    let cache = cx.default_global::<Cache>();
    let (state, render) = show(cache, &mut rcx.shown.borrow_mut(), source, &key);
    if render {
        spawn(key, rcx, cx);
    }
    #[cfg(test)]
    DRAWN.with_borrow_mut(|d| {
        d.push(match &state {
            Show::Image(g) => Drawn::Image(f32::from(g.size.height)),
            Show::Placeholder => Drawn::Placeholder,
            Show::Error(_) => Drawn::Error,
        })
    });

    let t = &rcx.theme;
    match state {
        Show::Image(g) => {
            // Auto margins center small images and collapse when the image overflows.
            let mut frame = div()
                .flex_none()
                .w(g.size.width * rcx.zoom)
                .max_w(gpui::relative(rcx.zoom))
                .mx_auto()
                .debug_selector(|| "graphic-frame".into());
            frame.style().aspect_ratio = aspect_ratio(g.size);
            let mut viewport = div().id(ids.next()).w_full().flex().overflow_x_scroll();
            viewport.style().restrict_scroll_to_axis = Some(true);
            viewport
                .child(frame.child(img(ImageSource::Render(g.image.clone())).size_full()))
                .into_any_element()
        }
        Show::Placeholder => match kind {
            Kind::Math => div().w_full().h(px(BASE_SIZE * 2.5)).into_any_element(),
            Kind::Mermaid => div()
                .w_full()
                .h(px(160.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(t.border)
                .text_sm()
                .text_color(t.muted)
                .child("Rendering diagram…")
                .into_any_element(),
        },
        Show::Error(e) => div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(t.code_bg)
            .text_size(px(13.5))
            .child(div().text_color(t.caution).child(e))
            .child(
                div()
                    .font_family(rcx.mono_font.clone())
                    .text_color(t.muted)
                    .child(SharedString::from(source.clone())),
            )
            .into_any_element(),
    }
}

fn spawn(key: Key, rcx: &RenderCx, cx: &mut App) {
    let theme = rcx.theme;
    let job = key.clone();
    let task = cx
        .background_executor()
        .spawn(async move { guarded(|| render(&job, &theme)) });
    let viewer = rcx.viewer.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let (evicted, release_mermaid, trim) = {
                let cache = cx.global_mut::<Cache>();
                let evicted = cache.finish(key, result);
                let release_mermaid = !cache.has_pending(Some(Kind::Mermaid));
                let trim = !cache.has_pending(None);
                (evicted, release_mermaid, trim)
            };
            for image in evicted {
                cx.drop_image(image, None);
            }
            let dropped_fonts = release_mermaid.then(take_mermaid_fonts).flatten();
            if dropped_fonts.is_some() || trim {
                cx.background_executor()
                    .spawn(async move {
                        drop(dropped_fonts);
                        if trim {
                            crate::platform::trim_heap();
                        }
                    })
                    .detach();
            }
            viewer.update(cx, |_, cx| cx.notify()).ok();
        })
        .ok();
    })
    .detach();
}

/// Runs a renderer. The renderers are third-party code fed with arbitrary
/// input; a bug in one must cost a block, not the whole app (hence
/// `panic = "unwind"` in the release profile), so a panic becomes an error.
fn guarded(render: impl FnOnce() -> Result<Graphic, String>) -> Result<Graphic, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(render))
        .unwrap_or_else(|_| Err("Could not render this block (renderer crashed)".into()))
}

fn rgb(c: Hsla) -> [f32; 3] {
    let c = Rgba::from(c);
    [c.r, c.g, c.b]
}

fn hex(c: Hsla) -> String {
    let c = Rgba::from(c);
    let b = |v: f32| (v * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

fn render(key: &Key, theme: &Theme) -> Result<Graphic, String> {
    let scale = key.scale as f32 / 100.;
    match key.kind {
        Kind::Math => {
            let svg = mdeditor_graphics::math_svg(MATH_EM, &key.source, rgb(theme.fg))?;
            rasterize(&svg, scale, &EMPTY_FONTS)
        }
        Kind::Mermaid => {
            let fonts = mermaid_fonts(&key.font);
            let svg = mermaid_svg(&key.source, theme, &key.font, &fonts)?;
            rasterize(&svg, scale, &fonts.db)
        }
    }
}

/// Math is drawn at KaTeX's default size: 1.21 × the body text.
const MATH_EM: f64 = BASE_SIZE as f64 * 1.21;

/// Fonts for diagrams, shared across concurrent Mermaid renders on background
/// threads and released once no Mermaid jobs remain pending so the system font
/// database and font byte copies don't stay resident while idle.
struct MermaidFonts {
    ui_font: String,
    /// System fonts for resvg, with `sans-serif` mapped to the UI font.
    db: Arc<usvg::fontdb::Database>,
    /// The UI font's regular and bold faces, so merman measures labels with
    /// the font they're drawn in. Without it, merman's built-in metrics
    /// (for "trebuchet ms") make wider fonts overflow their boxes.
    measure: Option<mdeditor_graphics::NativeFontContext>,
}

static MERMAID_FONTS: Mutex<Option<Arc<MermaidFonts>>> = Mutex::new(None);

fn mermaid_fonts(ui_font: &str) -> Arc<MermaidFonts> {
    mermaid_fonts_in(&MERMAID_FONTS, ui_font)
}

fn mermaid_fonts_in(slot: &Mutex<Option<Arc<MermaidFonts>>>, ui_font: &str) -> Arc<MermaidFonts> {
    // Only workers build fonts. Keep the slot locked through the first scan
    // so concurrent diagrams never construct duplicate databases. The UI takes
    // the slot only after the last pending Mermaid job has completed.
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fonts) = guard.as_ref().filter(|f| f.ui_font == ui_font) {
        return Arc::clone(fonts);
    }
    let fonts = Arc::new(build_mermaid_fonts(ui_font));
    *guard = Some(Arc::clone(&fonts));
    fonts
}

fn take_mermaid_fonts() -> Option<Arc<MermaidFonts>> {
    take_mermaid_fonts_in(&MERMAID_FONTS)
}

fn take_mermaid_fonts_in(slot: &Mutex<Option<Arc<MermaidFonts>>>) -> Option<Arc<MermaidFonts>> {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn build_mermaid_fonts(ui_font: &str) -> MermaidFonts {
    use usvg::fontdb::{Database, Family, Query, Weight};
    let mut db = Database::new();
    db.load_system_fonts();
    db.set_sans_serif_family(ui_font);
    let mut faces = Vec::new();
    for weight in [Weight::NORMAL, Weight::BOLD] {
        let query = Query {
            families: &[Family::Name(ui_font)],
            weight,
            ..Default::default()
        };
        if let Some(id) = db.query(&query) {
            db.with_face_data(id, |data, _| faces.push(data.to_vec()));
        }
    }
    let measure = (!faces.is_empty())
        .then(|| mdeditor_graphics::native_font_context(faces))
        .flatten();
    MermaidFonts {
        ui_font: ui_font.to_owned(),
        db: Arc::new(db),
        measure,
    }
}

/// Mermaid's "base" theme, with colors from our palette.
fn mermaid_config(t: &Theme, font: &str) -> serde_json::Value {
    let (border, note_bg, slice_text) = if t.dark {
        ("#5a6270", "#3d3a2e", t.bg)
    } else {
        ("#b4b6bc", "#fbf3d9", Hsla::white())
    };
    let font = format!("{font}, sans-serif");
    serde_json::json!({
        "theme": "base",
        "darkMode": t.dark,
        "fontFamily": font,
        "themeVariables": {
            "fontFamily": font,
            "background": hex(t.bg),
            "primaryColor": hex(t.code_bg),
            "primaryTextColor": hex(t.fg),
            "primaryBorderColor": border,
            "lineColor": hex(t.muted),
            "secondaryColor": hex(t.hover),
            "rowOdd": hex(t.bg),
            "rowEven": hex(t.hover),
            "tertiaryColor": hex(t.bar_bg),
            "noteBkgColor": note_bg,
            "noteTextColor": hex(t.fg),
            "noteBorderColor": hex(t.warning),
            "pie1": hex(t.accent),
            "pie2": hex(t.tip),
            "pie3": hex(t.important),
            "pie4": hex(t.warning),
            "pie5": hex(t.caution),
            "pie6": hex(t.syntax.ty),
            "pieStrokeColor": hex(t.bg),
            "pieOuterStrokeColor": hex(t.border),
            "pieSectionTextColor": hex(slice_text),
            "pieTitleTextColor": hex(t.fg),
            "pieLegendTextColor": hex(t.fg),
        }
    })
}

fn mermaid_svg(
    source: &str,
    theme: &Theme,
    ui_font: &str,
    fonts: &MermaidFonts,
) -> Result<String, String> {
    mdeditor_graphics::mermaid_svg_with_titles(
        source,
        mermaid_config(theme, ui_font),
        fonts.measure.as_ref(),
        &hex(theme.bar_bg),
    )
}

/// Math SVGs contain only paths, so they need no fonts.
static EMPTY_FONTS: LazyLock<Arc<usvg::fontdb::Database>> =
    LazyLock::new(|| Arc::new(usvg::fontdb::Database::new()));

/// Picks a font for a character the label's font lacks (e.g. `→` in Noto
/// Sans). usvg's default takes the first face that has it, often a monospace
/// one, and when that face covers the whole label usvg draws the whole label
/// with it. So prefer, in order: a non-monospace face, not a mismatched-style
/// face that also covers Latin letters (when a fallback covers every character
/// of the run, usvg replaces the whole run with it, which would strip italics
/// from the label; a symbol, emoji or CJK face that only fills the gaps keeps
/// the base face for the rest of the label), the label's style (see
/// [`style_distance`]), one from the same family group ("Noto Sans Symbols"
/// for "Noto Sans"), a symbol face (it only fills the gaps), and the closest
/// weight.
///
/// The style is a preference, not a filter: symbol, emoji and CJK fonts
/// usually have upright faces only, and an upright `→` in an italic label
/// beats a missing glyph box (issue #55). When only a full-coverage upright
/// face has the glyph, usvg still uses it rather than drawing a missing-glyph
/// box.
fn fallback_font(
    c: char,
    exclude: &[usvg::fontdb::ID],
    db: &mut Arc<usvg::fontdb::Database>,
) -> Option<usvg::fontdb::ID> {
    let db = &**db;
    let base = db.face(*exclude.first()?)?;
    let base_group = base.families.first()?.0.split(' ').next()?;

    // Pre-rank candidates by cheap in-memory metadata so we parse only the
    // highest-priority font files until no remaining face can beat the best
    // match found so far. `order` preserves exact `db.faces()` tie-breaking.
    type Key = (bool, bool, u8, bool, bool, u16, usize);
    let mut candidates: Vec<(Key, usvg::fontdb::ID)> = db
        .faces()
        .enumerate()
        .filter(|(_, f)| !exclude.contains(&f.id))
        .map(|(order, f)| {
            let family = f.families.first().map_or("", |f| f.0.as_str());
            let style = style_distance(f.style, base.style);
            let lower_bound = (
                f.monospaced || family.contains("Mono"),
                false,
                style,
                !family.starts_with(base_group),
                !family.contains("Symbol"),
                f.weight.0.abs_diff(base.weight.0),
                order,
            );
            (lower_bound, f.id)
        })
        .collect();
    candidates.sort_unstable_by_key(|(lb, _)| *lb);

    let mut best: Option<(Key, usvg::fontdb::ID)> = None;
    for (lb, id) in candidates {
        if best.is_some_and(|(best_key, _)| lb >= best_key) {
            break;
        }
        let style = lb.2;
        let Some(latin_takeover) = db
            .with_face_data(id, |data, index| {
                let face = ttf_parser::Face::parse(data, index).ok()?;
                face.glyph_index(c)?;
                Some(style > 0 && face.glyph_index('a').is_some())
            })
            .flatten()
        else {
            continue;
        };
        let actual = (lb.0, latin_takeover, lb.2, lb.3, lb.4, lb.5, lb.6);
        if best.is_none_or(|(best_key, _)| actual < best_key) {
            best = Some((actual, id));
        }
    }
    best.map(|(_, id)| id)
}

/// How far a fallback face's style is from the label's: 0 for the same
/// style, 1 for italic and oblique (both slanted), 2 for upright and slanted.
fn style_distance(face: usvg::fontdb::Style, label: usvg::fontdb::Style) -> u8 {
    use usvg::fontdb::Style;
    match (face, label) {
        _ if face == label => 0,
        (Style::Normal, _) | (_, Style::Normal) => 2,
        _ => 1,
    }
}

fn rasterize(
    svg: &str,
    scale: f32,
    fonts: &Arc<usvg::fontdb::Database>,
) -> Result<Graphic, String> {
    let opts = usvg::Options {
        fontdb: fonts.clone(),
        font_resolver: usvg::FontResolver {
            select_font: usvg::FontResolver::default_font_selector(),
            select_fallback: Box::new(fallback_font),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &opts).map_err(|e| e.to_string())?;
    let logical = tree.size();
    let (w, h) = (logical.width(), logical.height());
    // Keep layout (including subpixel rounding) independent of bitmap resolution.
    // Even an extreme aspect ratio must have a finite, positive size (issue #54).
    let device_scale = scale.max(1.);
    let layout_scale = device_scale.min(MAX_SIDE / w.max(h).max(1.));
    let pixels = |side: f32, scale: f32| (side * scale).ceil().clamp(1., MAX_SIDE);
    let size = size(
        px(pixels(w, layout_scale) / layout_scale),
        px(pixels(h, layout_scale) / layout_scale),
    );

    // The frame fits the column before zoom. Its maximum width is independent
    // of window size, so resizing never triggers another render. device_scale
    // already includes both HiDPI and zoom above 100%.
    let column = (CONTENT_MAX_WIDTH * device_scale).ceil();
    let scale = layout_scale.min(column / w);
    let pw = pixels(w, scale).min(column) as u32;
    let ph = pixels(h, scale) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(pw, ph).ok_or("empty image")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    // tiny-skia gives premultiplied RGBA; GPUI wants straight BGRA.
    let image = pixmap_to_render_image(pixmap).ok_or("bad image")?;
    Ok(Graphic { image, size })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolbarIcon {
    Preview,
    Source,
    ExportPdf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Icon {
    Toolbar(ToolbarIcon),
    CodeCopy { copied: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IconKey {
    icon: Icon,
    dark: bool,
    scale: u32,
}

#[derive(Default)]
struct IconCache(Vec<(IconKey, Arc<RenderImage>)>);

impl Global for IconCache {}

pub(crate) fn pixmap_to_render_image(pixmap: resvg::tiny_skia::Pixmap) -> Option<Arc<RenderImage>> {
    let (w, h) = (pixmap.width(), pixmap.height());
    // tiny-skia gives premultiplied RGBA; GPUI wants straight BGRA.
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let buffer = image::RgbaImage::from_raw(w, h, data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

pub(crate) fn rasterize_icon(
    side_px: f32,
    color: Hsla,
    stroke: resvg::tiny_skia::Stroke,
    scale_factor: f32,
    draw: impl FnOnce(&mut resvg::tiny_skia::PathBuilder),
) -> Option<Arc<RenderImage>> {
    use resvg::tiny_skia::{Color, Paint, PathBuilder, Pixmap, Transform};
    let scale = scale_factor.max(1.);
    let side = (side_px * scale).ceil() as u32;
    let mut pixmap = Pixmap::new(side, side)?;
    let mut pb = PathBuilder::new();
    draw(&mut pb);
    let path = pb.finish()?;
    let c = gpui::Rgba::from(color);
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(Color::from_rgba(c.r, c.g, c.b, c.a)?);
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        Transform::from_scale(scale, scale),
        None,
    );
    pixmap_to_render_image(pixmap)
}

// Rasterize small vector icons at native resolution into a tiny cached
// RenderImage rather than calling `window.paint_path`, which would trigger
// full-window 4x MSAA path intermediate GPU textures (~80 MiB on HiDPI).
pub(crate) fn cached_icon(
    icon: Icon,
    dark: bool,
    scale_factor: f32,
    render: impl FnOnce() -> Option<Arc<RenderImage>>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = IconKey {
        icon,
        dark,
        scale: (scale_factor * 100.).round() as u32,
    };
    let cache = &mut cx.default_global::<IconCache>().0;
    if let Some((_, image)) = cache.iter().find(|(k, _)| *k == key) {
        return Some(Arc::clone(image));
    }
    let image = render()?;
    // Share the two former eight-entry budgets across toolbar and code icons.
    const MAX_CACHED_ICONS: usize = 16;
    let evicted = (cache.len() == MAX_CACHED_ICONS).then(|| cache.remove(0).1);
    cache.push((key, Arc::clone(&image)));
    if let Some(old) = evicted {
        cx.drop_image(old, None);
    }
    Some(image)
}

/// Width over height, or `None` (no fixed ratio) for a size that has no
/// finite, positive ratio, which taffy can't lay out.
fn aspect_ratio(size: Size<Pixels>) -> Option<f32> {
    let ratio = f32::from(size.width) / f32::from(size.height);
    (ratio.is_finite() && ratio > 0.).then_some(ratio)
}

/// Number of (ready, failed, pending) cache entries for each kind, for tests.
#[cfg(test)]
pub(crate) fn cache_stats(cx: &App, kind: Kind) -> (usize, usize, usize) {
    let mut stats = (0, 0, 0);
    if let Some(cache) = cx.try_global::<Cache>() {
        for (k, slot) in &cache.slots {
            if k.kind == kind {
                match slot {
                    Slot::Ready { .. } => stats.0 += 1,
                    Slot::Failed(_) => stats.1 += 1,
                    Slot::Pending => stats.2 += 1,
                }
            }
        }
    }
    stats
}

/// What [`element`] showed for a block, for tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Drawn {
    /// An image, with its logical height.
    Image(f32),
    Placeholder,
    Error,
}

#[cfg(test)]
thread_local! {
    static DRAWN: RefCell<Vec<Drawn>> = const { RefCell::new(Vec::new()) };
}

/// What [`element`] showed since the last call, oldest first, for tests
/// (GPUI's `debug_bounds` keeps elements of earlier frames).
#[cfg(test)]
pub(crate) fn take_drawn() -> Vec<Drawn> {
    DRAWN.take()
}

/// Lowers the cache budget, so tests can fill it with small images.
#[cfg(test)]
pub(crate) fn set_cache_budget(cx: &mut App, bytes: usize) {
    cx.default_global::<Cache>().budget = bytes;
}

/// The pixel data in the cache, in bytes, for tests.
#[cfg(test)]
pub(crate) fn cache_bytes(cx: &App) -> usize {
    cx.try_global::<Cache>().map_or(0, |c| c.bytes)
}

/// Number of blocks with a previous image, for tests.
#[cfg(test)]
pub(crate) fn shown_len(shown: &Shown) -> usize {
    shown.images.len()
}

#[cfg(test)]
mod tests;
