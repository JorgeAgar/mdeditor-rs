//! Direct Markdown-to-PDF layout and rendering engine built on krilla.
use crate::{
    Options,
    fonts::{DiagramFont, FontCatalog, FontStyle, LoadedFont},
    media::{self, Picture, PictureKind},
    svg_render::{self, SvgFontCache},
};
use krilla::{
    Document as KrillaDocument, SerializeSettings,
    action::{Action, LinkAction},
    annotation::{Annotation, LinkAnnotation, Target},
    color::rgb,
    destination::{Destination, NamedDestination, XyzDestination},
    geom::{PathBuilder, Point, Quadrilateral, Rect, Size, Transform},
    outline::{Outline, OutlineNode},
    page::PageSettings,
    paint::{Fill, Stroke},
    surface::Surface,
    tagging::{ArtifactType, ContentTag, ListNumbering, TableHeaderScope, Tag, TagGroup, TagTree},
    text::KrillaGlyph,
};
use mdview_core::{
    highlight::{Highlight, Tok},
    markdown::{Align, BOLD, Block, CODE, Document, ITALIC, Link, RichText, STRIKE},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_segmentation::UnicodeSegmentation;

const COLOR_TEXT: [u8; 3] = [0x22, 0x2b, 0x38];
const COLOR_HEADING: [u8; 3] = [0x16, 0x38, 0x5b];
const COLOR_LINK: [u8; 3] = [0x16, 0x5f, 0xa3];
const COLOR_TABLE_STROKE: [u8; 3] = [0xc7, 0xd0, 0xdb];
const COLOR_QUOTE_BORDER: [u8; 3] = [0x80, 0x80, 0x80];
const COLOR_RULE: [u8; 3] = [0x22, 0x2b, 0x38];

const BODY_SIZE: f32 = 11.0;
const CODE_SIZE: f32 = 9.0;
const FOOTNOTE_LABEL_SIZE: f32 = 7.5;
const FOOTNOTE_LABEL_RAISE: f32 = 3.5;

const BODY_LINE_HEIGHT: f32 = 15.2;
const CODE_LINE_HEIGHT: f32 = 12.2;
const BLOCK_GAP: f32 = 8.0;
const LIST_ITEM_GAP: f32 = 3.0;
const LIST_INDENT: f32 = 14.0;
const QUOTE_INSET: f32 = 12.0;
const TABLE_INSET: f32 = 5.0;

fn token_color(tok: Tok) -> [u8; 3] {
    match tok {
        Tok::Keyword => [0xa4, 0x49, 0xab],
        Tok::Type => [0x38, 0x82, 0xb7],
        Tok::Function => [0x5b, 0x79, 0xe3],
        Tok::String => [0x64, 0x9f, 0x57],
        Tok::Number => [0xad, 0x6e, 0x25],
        Tok::Comment => [0x8c, 0x8e, 0x94],
        Tok::Constant => [0xc1, 0x84, 0x01],
        Tok::Attr | Tok::Tag => [0x5c, 0x78, 0xe2],
        Tok::Variable | Tok::Property | Tok::Deleted => [0xd3, 0x60, 0x4f],
        Tok::Inserted => [0x66, 0x9f, 0x59],
        Tok::Meta => [0x7e, 0x80, 0x87],
    }
}

fn rgb_color([r, g, b]: [u8; 3]) -> rgb::Color {
    rgb::Color::new(r, g, b)
}

fn page_dimensions(paper: &str) -> (f32, f32) {
    if paper == "a4" {
        (210.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4)
    } else {
        (612.0, 792.0)
    }
}

type Headings<'a> = HashSet<&'a str>;

fn collect_headings_and_footnotes<'a>(
    blocks: &'a [Block],
    headings: &mut Headings<'a>,
    footnotes: &mut HashSet<String>,
) {
    for block in blocks {
        match block {
            Block::Heading { slug, .. } => {
                headings.insert(slug);
            }
            Block::Footnote { label, blocks } => {
                footnotes.insert(footnote_key(label));
                collect_headings_and_footnotes(blocks, headings, footnotes);
            }
            Block::Quote { blocks, .. } => {
                collect_headings_and_footnotes(blocks, headings, footnotes);
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_headings_and_footnotes(&item.blocks, headings, footnotes);
                }
            }
            _ => {}
        }
    }
}

/// Returns `true` if any internal heading or footnote link appears before its
/// destination in document order (so a fast geometry-only dry-run pass is
/// needed to resolve forward link targets while streaming pages).
fn has_forward_anchor_links(
    blocks: &[Block],
    headings: &Headings<'_>,
    defined_footnotes: &HashSet<String>,
) -> bool {
    fn check_rich(
        text: &RichText,
        headings: &Headings<'_>,
        defined_footnotes: &HashSet<String>,
        seen: &HashSet<String>,
    ) -> bool {
        for link in &text.links {
            match link {
                Link::Url(url) => {
                    if let Some(LinkDest::Anchor(id)) = target(url, headings)
                        && !seen.contains(&id)
                    {
                        return true;
                    }
                }
                Link::Footnote(label) => {
                    let key = footnote_key(label);
                    if defined_footnotes.contains(&key) && !seen.contains(&key) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn walk(
        blocks: &[Block],
        headings: &Headings<'_>,
        defined_footnotes: &HashSet<String>,
        seen: &mut HashSet<String>,
    ) -> bool {
        for block in blocks {
            match block {
                Block::Heading { slug, text, .. } => {
                    if check_rich(text, headings, defined_footnotes, seen) {
                        return true;
                    }
                    if !slug.is_empty() {
                        seen.insert(slug.clone());
                    }
                }
                Block::Paragraph(text) => {
                    if check_rich(text, headings, defined_footnotes, seen) {
                        return true;
                    }
                }
                Block::Table { header, rows, .. } => {
                    for cell in header {
                        if check_rich(cell, headings, defined_footnotes, seen) {
                            return true;
                        }
                    }
                    for row in rows {
                        for cell in row {
                            if check_rich(cell, headings, defined_footnotes, seen) {
                                return true;
                            }
                        }
                    }
                }
                Block::Images(images) => {
                    for img in images {
                        if let Some(url) = img.link.as_deref()
                            && let Some(LinkDest::Anchor(id)) = target(url, headings)
                            && !seen.contains(&id)
                        {
                            return true;
                        }
                    }
                }
                Block::Quote { blocks, .. } => {
                    if walk(blocks, headings, defined_footnotes, seen) {
                        return true;
                    }
                }
                Block::Footnote { label, blocks } => {
                    seen.insert(footnote_key(label));
                    if walk(blocks, headings, defined_footnotes, seen) {
                        return true;
                    }
                }
                Block::List { items, .. } => {
                    for item in items {
                        if walk(&item.blocks, headings, defined_footnotes, seen) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    let mut seen = HashSet::new();
    walk(blocks, headings, defined_footnotes, &mut seen)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkDest {
    Url(String),
    Anchor(String),
}

// A colon cannot occur in a heading slug. Match the parser's Unicode folding.
fn footnote_key(label: &str) -> String {
    format!(
        "footnote:{}",
        unicase::UniCase::unicode(label).to_folded_case()
    )
}

fn target(url: &str, headings: &Headings<'_>) -> Option<LinkDest> {
    if let Some(anchor) = url.strip_prefix('#').filter(|s| !s.is_empty()) {
        let id = percent_encoding::percent_decode_str(anchor)
            .decode_utf8()
            .ok()?
            .to_lowercase();
        return headings
            .contains(id.as_str())
            .then_some(LinkDest::Anchor(id));
    }
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|p| {
            url.get(..p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        })
        .then(|| LinkDest::Url(url.to_owned()))
}

#[derive(Clone)]
struct InlineSegment {
    text: String,
    style: FontStyle,
    size: f32,
    color: [u8; 3],
    strike: bool,
    y_offset: f32,
    link: Option<(usize, LinkDest)>,
}

#[derive(Clone)]
struct GlyphRun {
    x_offset: f32,
    y_offset: f32,
    face_id: usize,
    size: f32,
    color: [u8; 3],
    text: String,
    glyphs: Vec<KrillaGlyph>,
}

#[derive(Clone)]
struct StrikeSpan {
    x0: f32,
    x1: f32,
    y_above_baseline: f32,
    thickness: f32,
    color: [u8; 3],
}

#[derive(Clone)]
struct LineLinkSpan {
    link_id: usize,
    dest: LinkDest,
    x0: f32,
    x1: f32,
}

struct WrappedLine {
    runs: Vec<GlyphRun>,
    strikes: Vec<StrikeSpan>,
    links: Vec<LineLinkSpan>,
    width: f32,
    ascent: f32,
    height: f32,
}

#[cfg_attr(test, derive(Clone))]
enum DrawItem {
    Begin(TagGroup),
    End,
    Glyphs {
        x: f32,
        baseline_y: f32,
        face_id: usize,
        size: f32,
        color: [u8; 3],
        text: String,
        glyphs: Vec<KrillaGlyph>,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        width: f32,
        color: [u8; 3],
    },
    Picture {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        picture: Picture,
    },
}

#[cfg_attr(test, derive(Clone))]
struct PageLinkRect {
    link_id: usize,
    dest: LinkDest,
    rect: [f32; 4],
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct PageContent {
    items: Vec<DrawItem>,
    links: Vec<PageLinkRect>,
}

struct QuoteBar {
    x: f32,
    start_y: f32,
}

#[cfg(test)]
pub struct RenderedDocument {
    krilla_doc: KrillaDocument,
    pages: Vec<PageContent>,
    destinations: HashMap<String, XyzDestination>,
    outline: Vec<(u8, String, XyzDestination)>,
    page_h: f32,
    margin_pt: f32,
    catalog: FontCatalog,
    emitted_pictures: Vec<(f64, Picture)>,
    emitted_links: Vec<LinkDest>,
    emitted_texts: Vec<String>,
}

#[cfg(test)]
impl RenderedDocument {
    pub fn into_pdf(self) -> Result<Vec<u8>, String> {
        let Self {
            krilla_doc,
            pages,
            destinations,
            outline,
            catalog,
            emitted_pictures,
            emitted_links,
            emitted_texts,
            ..
        } = self;
        drop((
            pages,
            destinations,
            outline,
            catalog,
            emitted_pictures,
            emitted_links,
            emitted_texts,
        ));
        media::clear_scratch_pool();
        krilla_doc.finish().map_err(|e| format!("{e:?}"))
    }
}

fn build_outline(entries: &[(u8, String, XyzDestination)]) -> Outline {
    let mut roots: Vec<(u8, OutlineNode)> = Vec::new();
    let mut stack: Vec<(u8, OutlineNode)> = Vec::new();

    let flush_to =
        |stack: &mut Vec<(u8, OutlineNode)>, roots: &mut Vec<(u8, OutlineNode)>, level: u8| {
            while stack.last().is_some_and(|(l, _)| *l >= level) {
                let (l, node) = stack.pop().unwrap();
                if let Some((_, parent)) = stack.last_mut() {
                    parent.push_child(node);
                } else {
                    roots.push((l, node));
                }
            }
        };

    for (level, title, dest) in entries {
        flush_to(&mut stack, &mut roots, *level);
        stack.push((*level, OutlineNode::new(title.clone(), dest.clone())));
    }
    flush_to(&mut stack, &mut roots, 0);

    let mut outline = Outline::new();
    for (_, node) in roots {
        outline.push_child(node);
    }
    outline
}

#[derive(Default)]
struct PreRenderedMedia {
    math: HashMap<String, (Option<Picture>, usize)>,
    mermaid: HashMap<String, (Option<Picture>, usize)>,
    images: HashMap<String, (Option<Picture>, usize)>,
}

impl PreRenderedMedia {
    fn get_or_take(
        map: &mut HashMap<String, (Option<Picture>, usize)>,
        key: &str,
        dry_run: bool,
    ) -> Option<Picture> {
        if dry_run {
            return map.get(key).and_then(|(pic, _)| pic.clone());
        }
        let remove = if let Some((_, count)) = map.get_mut(key) {
            *count = count.saturating_sub(1);
            *count == 0
        } else {
            return None;
        };
        if remove {
            map.remove(key).and_then(|(pic, _)| pic)
        } else {
            map.get(key).and_then(|(pic, _)| pic.clone())
        }
    }

    fn take_math(&mut self, key: &str, dry_run: bool) -> Option<Picture> {
        Self::get_or_take(&mut self.math, key, dry_run)
    }

    fn take_mermaid(&mut self, key: &str, dry_run: bool) -> Option<Picture> {
        Self::get_or_take(&mut self.mermaid, key, dry_run)
    }

    fn take_image(&mut self, key: &str, dry_run: bool) -> Option<Picture> {
        Self::get_or_take(&mut self.images, key, dry_run)
    }
}

struct PreShapedBlock {
    lines: Vec<WrappedLine>,
    links: Vec<LinkDest>,
}

type PrimaryFonts = HashMap<FontStyle, (usize, LoadedFont)>;

fn all_covered_ltr(text: &str, font: &LoadedFont) -> bool {
    if text.is_ascii() {
        return true;
    }
    for ch in text.chars() {
        if is_rtl_char(ch) {
            return false;
        }
        if !ch.is_control()
            && !ch.is_whitespace()
            && ch != '\u{200b}'
            && ch != '\u{feff}'
            && !font.has_glyph(ch)
        {
            return false;
        }
    }
    true
}

fn build_visual_line_primary(
    merged: Vec<InlineSegment>,
    base_line_height: f32,
    primary: &PrimaryFonts,
) -> WrappedLine {
    let mut runs = Vec::with_capacity(merged.len());
    let mut strikes = Vec::new();
    let mut links = Vec::new();
    let mut cur_x = 0.0f32;
    let mut max_ascent = 0.0f32;
    let mut max_descent = 0.0f32;

    for seg in merged {
        let seg_x0 = cur_x;
        let (face_id, font) = &primary[&seg.style];
        let (glyphs, adv_em) = font.shape(&seg.text, false);
        let width = adv_em * seg.size;
        let asc = font.ascent_em * seg.size;
        let desc = (-font.descent_em).max(0.0) * seg.size;
        max_ascent = max_ascent.max(asc + seg.y_offset.max(0.0));
        max_descent = max_descent.max(desc);
        if seg.strike && width > 0.0 {
            strikes.push(StrikeSpan {
                x0: cur_x,
                x1: cur_x + width,
                y_above_baseline: font.strikeout_pos_em * seg.size + seg.y_offset,
                thickness: (font.strikeout_size_em * seg.size).max(0.5),
                color: seg.color,
            });
        }
        runs.push(GlyphRun {
            x_offset: cur_x,
            y_offset: seg.y_offset,
            face_id: *face_id,
            size: seg.size,
            color: seg.color,
            text: seg.text,
            glyphs,
        });
        cur_x += width;
        if let Some((link_id, dest)) = seg.link
            && cur_x > seg_x0
        {
            links.push(LineLinkSpan {
                link_id,
                dest,
                x0: seg_x0,
                x1: cur_x,
            });
        }
    }

    let natural_h = max_ascent + max_descent;
    let height = base_line_height.max(natural_h + 2.0);
    let ascent = if max_ascent > 0.0 {
        max_ascent.max(height * 0.72)
    } else {
        height * 0.72
    };

    WrappedLine {
        runs,
        strikes,
        links,
        width: cur_x,
        ascent,
        height,
    }
}

enum LineUnit<'a> {
    Whitespace(&'a InlineSegment, &'a str),
    Word(Vec<(&'a InlineSegment, &'a str)>),
}

fn collect_line_units(hard_line: &[InlineSegment]) -> Vec<LineUnit<'_>> {
    let mut units: Vec<LineUnit<'_>> = Vec::new();
    for seg in hard_line {
        for (tok, is_ws) in TokenIter::new(&seg.text) {
            if is_ws {
                units.push(LineUnit::Whitespace(seg, tok));
            } else if let Some(LineUnit::Word(parts)) = units.last_mut() {
                parts.push((seg, tok));
            } else {
                units.push(LineUnit::Word(vec![(seg, tok)]));
            }
        }
    }
    units
}

fn wrap_hard_line_primary(
    hard_line: &[InlineSegment],
    max_width: f32,
    base_line_height: f32,
    preserve_spaces: bool,
    primary: &PrimaryFonts,
    visual_lines: &mut Vec<WrappedLine>,
) {
    if hard_line.is_empty() {
        visual_lines.push(WrappedLine {
            runs: Vec::new(),
            strikes: Vec::new(),
            links: Vec::new(),
            width: 0.0,
            ascent: base_line_height * 0.72,
            height: base_line_height,
        });
        return;
    }
    let mut current: Vec<InlineSegment> = Vec::new();
    let mut cur_w = 0.0f32;

    for unit in collect_line_units(hard_line) {
        match unit {
            LineUnit::Whitespace(seg, tok) => {
                if !preserve_spaces && current.is_empty() {
                    continue;
                }
                let (_, font) = &primary[&seg.style];
                let tok_w = font.measure_em(tok) * seg.size;
                if preserve_spaces && cur_w > 0.0 && cur_w + tok_w > max_width {
                    let line_segs = std::mem::take(&mut current);
                    visual_lines.push(build_visual_line_primary(
                        line_segs,
                        base_line_height,
                        primary,
                    ));
                    cur_w = 0.0;
                }
                push_segment_text(&mut current, seg, tok);
                cur_w += tok_w;
            }
            LineUnit::Word(parts) => {
                let word_w: f32 = parts
                    .iter()
                    .map(|(seg, tok)| primary[&seg.style].1.measure_em(tok) * seg.size)
                    .sum();
                if cur_w > 0.0
                    && cur_w + word_w > max_width
                    && !(preserve_spaces && is_whitespace_only(&current))
                {
                    if !preserve_spaces {
                        trim_trailing_spaces(&mut current);
                    }
                    if !current.is_empty() {
                        let line_segs = std::mem::take(&mut current);
                        visual_lines.push(build_visual_line_primary(
                            line_segs,
                            base_line_height,
                            primary,
                        ));
                        cur_w = 0.0;
                    }
                }
                if cur_w + word_w > max_width {
                    for (seg, tok) in parts {
                        let (_, font) = &primary[&seg.style];
                        let mut piece = String::new();
                        let mut piece_w = 0.0f32;
                        for g in tok.graphemes(true) {
                            let gw = font.measure_em(g) * seg.size;
                            if (!piece.is_empty() || !current.is_empty())
                                && cur_w + piece_w + gw > max_width
                            {
                                if !piece.is_empty() {
                                    push_segment_text(&mut current, seg, &piece);
                                    piece.clear();
                                }
                                let line_segs = std::mem::take(&mut current);
                                visual_lines.push(build_visual_line_primary(
                                    line_segs,
                                    base_line_height,
                                    primary,
                                ));
                                cur_w = 0.0;
                                piece_w = 0.0;
                            }
                            piece.push_str(g);
                            piece_w += gw;
                        }
                        if !piece.is_empty() {
                            push_segment_text(&mut current, seg, &piece);
                            cur_w += piece_w;
                        }
                    }
                } else {
                    for (seg, tok) in parts {
                        push_segment_text(&mut current, seg, tok);
                    }
                    cur_w += word_w;
                }
            }
        }
    }
    if !preserve_spaces {
        trim_trailing_spaces(&mut current);
    }
    if !current.is_empty() || visual_lines.is_empty() {
        visual_lines.push(build_visual_line_primary(
            current,
            base_line_height,
            primary,
        ));
    }
}

fn wrap_segments_primary(
    segments: &[InlineSegment],
    max_width: f32,
    base_line_height: f32,
    preserve_spaces: bool,
    primary: &PrimaryFonts,
) -> Vec<WrappedLine> {
    if !segments.iter().any(|s| s.text.contains('\n')) {
        let mut visual_lines = Vec::new();
        wrap_hard_line_primary(
            segments,
            max_width,
            base_line_height,
            preserve_spaces,
            primary,
            &mut visual_lines,
        );
        return visual_lines;
    }
    let mut hard_lines: Vec<Vec<InlineSegment>> = vec![Vec::new()];
    for seg in segments {
        let mut parts = seg.text.split('\n').peekable();
        while let Some(part) = parts.next() {
            if !part.is_empty() {
                let mut s = seg.clone();
                s.text = part.to_owned();
                hard_lines.last_mut().unwrap().push(s);
            }
            if parts.peek().is_some() {
                hard_lines.push(Vec::new());
            }
        }
    }
    let mut visual_lines = Vec::new();
    for hard_line in hard_lines {
        wrap_hard_line_primary(
            &hard_line,
            max_width,
            base_line_height,
            preserve_spaces,
            primary,
            &mut visual_lines,
        );
    }
    visual_lines
}

struct RichBlockStyle {
    size: f32,
    color: [u8; 3],
    bold: bool,
    line_h: f32,
}

fn normalize_rich_tabs(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains('\t') {
        std::borrow::Cow::Owned(value.replace('\t', " "))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

fn try_preshape_rich_block(
    text: &RichText,
    block_style: RichBlockStyle,
    max_width: f32,
    headings: &Headings<'_>,
    primary: &PrimaryFonts,
) -> Option<PreShapedBlock> {
    let RichBlockStyle {
        size: base_size,
        color: base_color,
        bold: base_bold,
        line_h,
    } = block_style;
    let mut segs = Vec::with_capacity(text.spans.len());
    let mut link_ids: HashMap<u32, (usize, LinkDest)> = HashMap::new();
    let mut links = Vec::new();
    for span in &text.spans {
        let value = &text.text[span.range.clone()];
        if value.is_empty() {
            continue;
        }
        let value = normalize_rich_tabs(value);
        let is_code = span.style & CODE != 0;
        let bold = base_bold || (span.style & BOLD != 0);
        let italic = span.style & ITALIC != 0;
        let style = FontStyle {
            mono: is_code,
            bold,
            italic,
        };
        let (_, font) = primary.get(&style)?;
        if !all_covered_ltr(&value, font) {
            return None;
        }
        let strike = span.style & STRIKE != 0;
        let link = span.link.and_then(|idx| {
            if let Some(existing) = link_ids.get(&idx) {
                return Some(existing.clone());
            }
            let dest = match text.links.get(idx as usize)? {
                Link::Url(url) => target(url, headings)?,
                Link::Footnote(label) => LinkDest::Anchor(footnote_key(label)),
            };
            let local_id = links.len();
            links.push(dest.clone());
            let entry = (local_id, dest);
            link_ids.insert(idx, entry.clone());
            Some(entry)
        });
        let color = if link.is_some() {
            COLOR_LINK
        } else {
            base_color
        };
        let size = if is_code {
            CODE_SIZE * (base_size / BODY_SIZE)
        } else {
            base_size
        };
        segs.push(InlineSegment {
            text: value.into_owned(),
            style,
            size,
            color,
            strike,
            y_offset: 0.0,
            link,
        });
    }
    let lines = wrap_segments_primary(&segs, max_width, line_h, false, primary);
    Some(PreShapedBlock { lines, links })
}

fn try_preshape_code_block(
    code: &str,
    highlights: &[Highlight],
    max_width: f32,
    primary: &PrimaryFonts,
) -> Option<PreShapedBlock> {
    let style = FontStyle {
        mono: true,
        bold: false,
        italic: false,
    };
    let (_, font) = primary.get(&style)?;
    let trimmed = code.strip_suffix('\n').unwrap_or(code);
    if !all_covered_ltr(trimmed, font) {
        return None;
    }
    let mut all_lines = Vec::new();
    let mut line_start = 0usize;
    let mut hl_idx = 0usize;

    for raw_line in trimmed.split('\n') {
        let line_end = line_start + raw_line.len();
        while hl_idx < highlights.len() && highlights[hl_idx].range.end <= line_start {
            hl_idx += 1;
        }
        let mut segs = Vec::new();
        let mut pos = line_start;
        let mut i = hl_idx;
        while i < highlights.len() && highlights[i].range.start < line_end {
            let h = &highlights[i];
            let s = h.range.start.max(line_start);
            let e = h.range.end.min(line_end);
            if s > pos {
                segs.push(InlineSegment {
                    text: trimmed[pos..s].to_owned(),
                    style,
                    size: CODE_SIZE,
                    color: COLOR_TEXT,
                    strike: false,
                    y_offset: 0.0,
                    link: None,
                });
            }
            if e > s {
                segs.push(InlineSegment {
                    text: trimmed[s..e].to_owned(),
                    style,
                    size: CODE_SIZE,
                    color: token_color(h.tok),
                    strike: false,
                    y_offset: 0.0,
                    link: None,
                });
                pos = e;
            }
            i += 1;
        }
        if pos < line_end {
            segs.push(InlineSegment {
                text: trimmed[pos..line_end].to_owned(),
                style,
                size: CODE_SIZE,
                color: COLOR_TEXT,
                strike: false,
                y_offset: 0.0,
                link: None,
            });
        }
        if raw_line.contains('\t') {
            let mut column = 0;
            for seg in &mut segs {
                let mut expanded = String::new();
                for g in seg.text.graphemes(true) {
                    if g == "\t" {
                        let spaces = 4 - column % 4;
                        expanded.push_str(&" ".repeat(spaces));
                        column += spaces;
                    } else {
                        expanded.push_str(g);
                        column += 1;
                    }
                }
                seg.text = expanded;
            }
        }
        if segs.is_empty() {
            all_lines.push(WrappedLine {
                runs: Vec::new(),
                strikes: Vec::new(),
                links: Vec::new(),
                width: 0.0,
                ascent: CODE_LINE_HEIGHT * 0.75,
                height: CODE_LINE_HEIGHT,
            });
        } else {
            all_lines.extend(wrap_segments_primary(
                &segs,
                max_width,
                CODE_LINE_HEIGHT,
                true,
                primary,
            ));
        }
        line_start = line_end + 1;
    }
    Some(PreShapedBlock {
        lines: all_lines,
        links: Vec::new(),
    })
}

fn try_preshape_top_block(
    block: &Block,
    max_width: f32,
    headings: &Headings<'_>,
    primary: &PrimaryFonts,
) -> Option<PreShapedBlock> {
    match block {
        Block::Heading { level, text, .. } => {
            let size = match level {
                1 => BODY_SIZE * 1.4,
                2 => BODY_SIZE * 1.2,
                3 => BODY_SIZE * 1.1,
                _ => BODY_SIZE,
            };
            try_preshape_rich_block(
                text,
                RichBlockStyle {
                    size,
                    color: COLOR_HEADING,
                    bold: true,
                    line_h: size * 1.3,
                },
                max_width,
                headings,
                primary,
            )
        }
        Block::Paragraph(text) => try_preshape_rich_block(
            text,
            RichBlockStyle {
                size: BODY_SIZE,
                color: COLOR_TEXT,
                bold: false,
                line_h: BODY_LINE_HEIGHT,
            },
            max_width,
            headings,
            primary,
        ),
        Block::Code {
            code, highlights, ..
        } => try_preshape_code_block(code, highlights, max_width, primary),
        _ => None,
    }
}

enum MediaJob {
    Math(String),
    Mermaid(String),
    Image(String),
}

fn collect_media_jobs(
    blocks: &[Block],
    math_counts: &mut HashMap<String, usize>,
    mermaid_counts: &mut HashMap<String, usize>,
    image_counts: &mut HashMap<String, usize>,
    jobs: &mut Vec<MediaJob>,
) {
    for block in blocks {
        match block {
            Block::Math(s) => {
                let entry = math_counts.entry(s.to_string()).or_insert(0);
                if *entry == 0 {
                    jobs.push(MediaJob::Math(s.to_string()));
                }
                *entry += 1;
            }
            Block::Mermaid(s) => {
                let entry = mermaid_counts.entry(s.to_string()).or_insert(0);
                if *entry == 0 {
                    jobs.push(MediaJob::Mermaid(s.to_string()));
                }
                *entry += 1;
            }
            Block::Images(images) => {
                for img in images {
                    let entry = image_counts.entry(img.url.clone()).or_insert(0);
                    if *entry == 0 {
                        jobs.push(MediaJob::Image(img.url.clone()));
                    }
                    *entry += 1;
                }
            }
            Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
                collect_media_jobs(blocks, math_counts, mermaid_counts, image_counts, jobs);
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_media_jobs(
                        &item.blocks,
                        math_counts,
                        mermaid_counts,
                        image_counts,
                        jobs,
                    );
                }
            }
            _ => {}
        }
    }
}

fn collect_used_styles(blocks: &[Block], styles: &mut Vec<FontStyle>) {
    let mut add = |style: FontStyle| {
        if !styles.contains(&style) {
            styles.push(style);
        }
    };
    fn scan_rich(text: &RichText, base_bold: bool, add: &mut impl FnMut(FontStyle)) {
        for span in &text.spans {
            if span.range.is_empty() {
                continue;
            }
            add(FontStyle {
                mono: span.style & CODE != 0,
                bold: base_bold || (span.style & BOLD != 0),
                italic: span.style & ITALIC != 0,
            });
        }
    }
    fn scan_blocks(blocks: &[Block], add: &mut impl FnMut(FontStyle)) {
        for block in blocks {
            match block {
                Block::Heading { text, .. } => scan_rich(text, true, add),
                Block::Paragraph(text) => scan_rich(text, false, add),
                Block::Code { .. } => add(FontStyle {
                    mono: true,
                    bold: false,
                    italic: false,
                }),
                Block::Quote { callout, blocks } => {
                    if callout.is_some() {
                        add(FontStyle {
                            mono: false,
                            bold: true,
                            italic: false,
                        });
                    }
                    scan_blocks(blocks, add);
                }
                Block::Footnote { blocks, .. } => {
                    add(FontStyle {
                        mono: false,
                        bold: false,
                        italic: false,
                    });
                    scan_blocks(blocks, add);
                }
                Block::List { items, .. } => {
                    add(FontStyle {
                        mono: false,
                        bold: false,
                        italic: false,
                    });
                    for item in items {
                        scan_blocks(&item.blocks, add);
                    }
                }
                Block::Table { header, rows, .. } => {
                    for cell in header {
                        scan_rich(cell, true, add);
                    }
                    for row in rows {
                        for cell in row {
                            scan_rich(cell, false, add);
                        }
                    }
                }
                Block::Mermaid(_) => {
                    add(FontStyle {
                        mono: false,
                        bold: false,
                        italic: false,
                    });
                    add(FontStyle {
                        mono: false,
                        bold: true,
                        italic: false,
                    });
                }
                _ => {}
            }
        }
    }
    // Page numbers always use regular body font.
    add(FontStyle {
        mono: false,
        bold: false,
        italic: false,
    });
    scan_blocks(blocks, &mut add);
}

const MAX_MEDIA_THREADS: usize = 2;
const PRESHAPE_RING: usize = 16;
const MAX_PRESHAPE_THREADS: usize = 4;

fn prerender_media(doc: &Document, opts: &Options, catalog: &mut FontCatalog) -> PreRenderedMedia {
    let mut math_counts = HashMap::new();
    let mut mermaid_counts = HashMap::new();
    let mut image_counts = HashMap::new();
    let mut jobs = Vec::new();
    collect_media_jobs(
        &doc.blocks,
        &mut math_counts,
        &mut mermaid_counts,
        &mut image_counts,
        &mut jobs,
    );
    if jobs.is_empty() {
        return PreRenderedMedia::default();
    }

    // Start the largest Mermaid diagrams first so the critical-path diagram
    // runs on worker 0 while worker 1 drains smaller diagrams sequentially.
    jobs.sort_by_key(|job| match job {
        MediaJob::Mermaid(s) => (0u8, std::cmp::Reverse(s.len())),
        MediaJob::Image(s) => (1u8, std::cmp::Reverse(s.len())),
        MediaJob::Math(s) => (2u8, std::cmp::Reverse(s.len())),
    });

    let has_mermaid = !mermaid_counts.is_empty();
    let has_local_svg_text = image_counts
        .keys()
        .any(|url| media::local_svg_needs_system_fonts(&opts.base, url));
    let mermaid_needs_system_fonts = has_mermaid
        && catalog.mermaid_needs_system_fonts(mermaid_counts.keys().map(String::as_str));

    let diagram_font: Option<DiagramFont> =
        has_mermaid.then(|| catalog.diagram_font(mermaid_counts.keys().map(String::as_str)));
    if has_local_svg_text || mermaid_needs_system_fonts {
        // Local SVG text and non-bundled Mermaid labels can require installed
        // system fonts absent from the bundled body faces.
        catalog.ensure_system_fonts();
    }
    let svg_fontdb = if has_local_svg_text || mermaid_needs_system_fonts {
        Some(catalog.svg_fontdb())
    } else if has_mermaid {
        Some(catalog.svg_fontdb_for_mermaid())
    } else {
        None
    };
    let svg_font_family = catalog.body_family().to_owned();
    let base_dir = &opts.base;

    // When a document has several Mermaid diagrams, run merman layout first
    // (holding only compact SVG bytes) before parsing usvg trees in parallel.
    // This keeps the exact same critical-path latency while preventing finished
    // usvg trees from overlapping with the largest diagram's graph-layout peak.
    let split_mermaid_svg = mermaid_counts.len() > 2;
    enum RawMedia {
        Ready(Option<Picture>),
        MermaidSvg(Option<Vec<u8>>),
    }

    let run_job = |job: &MediaJob| -> RawMedia {
        match job {
            MediaJob::Math(s) => RawMedia::Ready(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mdeditor_graphics::math_svg(19.36, s, [0.1, 0.1, 0.1])
                }))
                .ok()
                .and_then(Result::ok)
                .and_then(|svg| media::svg_with_options(svg.into_bytes(), None, None)),
            ),
            MediaJob::Mermaid(s) => {
                let df = diagram_font.as_ref().unwrap();
                let rendered =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| df.render(s)))
                        .ok()
                        .and_then(Result::ok)
                        .map(String::into_bytes);
                if split_mermaid_svg {
                    RawMedia::MermaidSvg(rendered)
                } else {
                    RawMedia::Ready(rendered.and_then(|bytes| {
                        media::svg_with_options(bytes, Some(&svg_font_family), svg_fontdb.clone())
                    }))
                }
            }
            MediaJob::Image(url) => RawMedia::Ready(media::local_with_svg_opts(
                base_dir,
                url,
                Some(&svg_font_family),
                svg_fontdb.clone(),
            )),
        }
    };

    // Cap media concurrency at 2 workers so at most two Mermaid layouts or two
    // raster pixel buffers exist in memory simultaneously while keeping the
    // critical-path latency equal or faster.
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(jobs.len())
        .min(MAX_MEDIA_THREADS);

    let raw_results: Vec<RawMedia> = if threads <= 1 {
        jobs.iter().map(run_job).collect()
    } else {
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<RawMedia>>> =
            (0..jobs.len()).map(|_| Mutex::new(None)).collect();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= jobs.len() {
                            break;
                        }
                        *slots[i].lock().unwrap() = Some(run_job(&jobs[i]));
                    }
                });
            }
        });
        slots
            .into_iter()
            .map(|m| m.into_inner().unwrap().unwrap())
            .collect()
    };
    drop(diagram_font);

    let media_results: Vec<Option<Picture>> = if !split_mermaid_svg {
        raw_results
            .into_iter()
            .map(|r| match r {
                RawMedia::Ready(p) => p,
                RawMedia::MermaidSvg(_) => unreachable!(),
            })
            .collect()
    } else {
        let parse_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(jobs.len())
            .min(MAX_MEDIA_THREADS);
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<Picture>>> =
            (0..raw_results.len()).map(|_| Mutex::new(None)).collect();
        let raw_slots: Vec<Mutex<Option<RawMedia>>> = raw_results
            .into_iter()
            .map(|r| Mutex::new(Some(r)))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..parse_threads {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= raw_slots.len() {
                            break;
                        }
                        let raw = raw_slots[i].lock().unwrap().take().unwrap();
                        let pic = match raw {
                            RawMedia::Ready(p) => p,
                            RawMedia::MermaidSvg(bytes) => bytes.and_then(|b| {
                                media::svg_with_options(
                                    b,
                                    Some(&svg_font_family),
                                    svg_fontdb.clone(),
                                )
                            }),
                        };
                        *slots[i].lock().unwrap() = pic;
                    }
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap()).collect()
    };

    let mut out = PreRenderedMedia::default();
    for (job, pic) in jobs.into_iter().zip(media_results) {
        match job {
            MediaJob::Math(k) => {
                let count = math_counts.get(&k).copied().unwrap_or(1);
                out.math.insert(k, (pic, count));
            }
            MediaJob::Mermaid(k) => {
                let count = mermaid_counts.get(&k).copied().unwrap_or(1);
                out.mermaid.insert(k, (pic, count));
            }
            MediaJob::Image(k) => {
                let count = image_counts.get(&k).copied().unwrap_or(1);
                out.images.insert(k, (pic, count));
            }
        }
    }
    out
}

struct PreshapeRingState {
    next_claim: usize,
    consumed: usize,
    slots: Vec<Option<Option<PreShapedBlock>>>,
}

struct PreshapeRing {
    state: Mutex<PreshapeRingState>,
    space_cv: Condvar,
    ready_cv: Condvar,
}

impl PreshapeRing {
    fn new() -> Self {
        Self {
            state: Mutex::new(PreshapeRingState {
                next_claim: 0,
                consumed: 0,
                slots: (0..PRESHAPE_RING).map(|_| None).collect(),
            }),
            space_cv: Condvar::new(),
            ready_cv: Condvar::new(),
        }
    }

    fn claim_batch(&self, total: usize) -> Option<(usize, usize)> {
        let mut st = self.state.lock().unwrap();
        loop {
            if st.next_claim >= total {
                return None;
            }
            let in_flight = st.next_claim - st.consumed;
            if in_flight < PRESHAPE_RING {
                let avail = PRESHAPE_RING - in_flight;
                let batch = avail.min(total - st.next_claim).min(2);
                let start = st.next_claim;
                st.next_claim += batch;
                return Some((start, start + batch));
            }
            st = self.space_cv.wait(st).unwrap();
        }
    }

    fn publish_batch(&self, start: usize, results: Vec<Option<PreShapedBlock>>) {
        let mut st = self.state.lock().unwrap();
        for (offset, res) in results.into_iter().enumerate() {
            st.slots[(start + offset) % PRESHAPE_RING] = Some(res);
        }
        self.ready_cv.notify_one();
    }

    fn take_next(&self, idx: usize) -> Option<PreShapedBlock> {
        let mut st = self.state.lock().unwrap();
        let slot_idx = idx % PRESHAPE_RING;
        while st.slots[slot_idx].is_none() {
            st = self.ready_cv.wait(st).unwrap();
        }
        let val = st.slots[slot_idx].take().unwrap();
        st.consumed = idx + 1;
        self.space_cv.notify_all();
        val
    }
}

struct Layouter<'a> {
    opts: &'a Options,
    headings: Headings<'a>,
    defined_footnotes: HashSet<String>,
    catalog: FontCatalog,
    media: PreRenderedMedia,
    used_styles: Vec<FontStyle>,
    next_preshaped: Option<PreShapedBlock>,
    enable_preshape: bool,
    dry_run: bool,
    krilla_doc: KrillaDocument,
    page_settings: PageSettings,
    tag_tree: TagTree,
    tag_stack: Vec<TagGroup>,
    svg_fonts: SvgFontCache,
    num_face_id: usize,
    page_w: f32,
    page_h: f32,
    margin_pt: f32,
    content_left: f32,
    content_top: f32,
    content_width: f32,
    content_bottom: f32,
    current_page: PageContent,
    cur_page_idx: usize,
    cur_y: f32,
    at_top: bool,
    quote_bars: Vec<QuoteBar>,
    pending_markers: Vec<(WrappedLine, f32)>,
    pending_dests: Vec<(String, f32)>,
    destinations: HashMap<String, XyzDestination>,
    outline: Vec<(u8, String, XyzDestination)>,
    next_link_id: usize,
    #[cfg(test)]
    pages: Vec<PageContent>,
    #[cfg(test)]
    emitted_pictures: Vec<(f64, Picture)>,
    #[cfg(test)]
    emitted_links: Vec<LinkDest>,
    #[cfg(test)]
    emitted_texts: Vec<String>,
}

impl<'a> Layouter<'a> {
    fn new(doc: &'a Document, opts: &'a Options) -> Self {
        let mut headings = Headings::new();
        let mut defined_footnotes = HashSet::new();
        collect_headings_and_footnotes(&doc.blocks, &mut headings, &mut defined_footnotes);
        let (page_w, page_h) = page_dimensions(opts.paper);
        let margin_pt = f32::from(opts.margin) * 72.0 / 25.4;
        let content_left = margin_pt;
        let content_top = margin_pt;
        let content_width = (page_w - 2.0 * margin_pt).max(1.0);
        let content_bottom = (page_h - margin_pt).max(content_top + 1.0);

        let mut catalog = FontCatalog::new(opts.font.clone(), opts.mono.clone());
        let mut used_styles = Vec::with_capacity(8);
        collect_used_styles(&doc.blocks, &mut used_styles);
        catalog.preload_styles(&used_styles);
        let num_face_id = catalog.primary_face(FontStyle {
            mono: false,
            bold: false,
            italic: false,
        });
        let media = prerender_media(doc, opts, &mut catalog);
        let krilla_doc = KrillaDocument::new_with(SerializeSettings {
            render_svg_glyph_fn: krilla_svg::render_svg_glyph,
            ..Default::default()
        });
        let page_settings =
            PageSettings::from_wh(page_w, page_h).expect("page dimensions are positive");

        Self {
            opts,
            headings,
            defined_footnotes,
            catalog,
            media,
            used_styles,
            next_preshaped: None,
            enable_preshape: true,
            dry_run: false,
            krilla_doc,
            page_settings,
            tag_tree: TagTree::new(),
            tag_stack: Vec::new(),
            svg_fonts: SvgFontCache::default(),
            num_face_id,
            page_w,
            page_h,
            margin_pt,
            content_left,
            content_top,
            content_width,
            content_bottom,
            current_page: PageContent::default(),
            cur_page_idx: 0,
            cur_y: content_top,
            at_top: true,
            quote_bars: Vec::new(),
            pending_markers: Vec::new(),
            pending_dests: Vec::new(),
            destinations: HashMap::new(),
            outline: Vec::new(),
            next_link_id: 1,
            #[cfg(test)]
            pages: Vec::new(),
            #[cfg(test)]
            emitted_pictures: Vec::new(),
            #[cfg(test)]
            emitted_links: Vec::new(),
            #[cfg(test)]
            emitted_texts: Vec::new(),
        }
    }

    fn run_dry_pass_if_needed(&mut self, blocks: &[Block]) {
        if !has_forward_anchor_links(blocks, &self.headings, &self.defined_footnotes) {
            return;
        }
        self.dry_run = true;
        let left = self.content_left;
        let width = self.content_width;
        self.layout_blocks(blocks, left, width, 0, None, None, false);
        self.dry_run = false;
        self.cur_page_idx = 0;
        self.cur_y = self.content_top;
        self.at_top = true;
        self.quote_bars.clear();
        self.pending_markers.clear();
        self.pending_dests.clear();
        self.next_link_id = 1;
    }

    fn flush_current_page(&mut self) {
        if self.dry_run {
            return;
        }
        #[cfg(test)]
        self.pages.push(self.current_page.clone());

        let page_idx = self.cur_page_idx;
        let mut page = self.krilla_doc.start_page_with(self.page_settings.clone());

        // Group link rectangles by logical link_id so wrapped links emit
        // a single clickable PDF link annotation.
        if !self.current_page.links.is_empty() {
            let mut grouped: Vec<(usize, LinkDest, Vec<[f32; 4]>)> = Vec::new();
            let mut group_idx: HashMap<usize, usize> = HashMap::new();
            for l in self.current_page.links.drain(..) {
                if let Some(&idx) = group_idx.get(&l.link_id) {
                    grouped[idx].2.push(l.rect);
                } else {
                    let idx = grouped.len();
                    group_idx.insert(l.link_id, idx);
                    grouped.push((l.link_id, l.dest, vec![l.rect]));
                }
            }
            for (_, dest, rects) in grouped {
                let target = match dest {
                    LinkDest::Url(url) => Target::Action(Action::Link(LinkAction::new(url))),
                    LinkDest::Anchor(slug) => {
                        let Some(xyz) = self.destinations.get(&slug).cloned() else {
                            continue;
                        };
                        Target::Destination(Destination::Named(NamedDestination::new(slug, xyz)))
                    }
                };
                if rects.len() == 1 {
                    let [x0, y0, x1, y1] = rects[0];
                    if let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) {
                        page.add_annotation(Annotation::from(LinkAnnotation::new(rect, target)));
                    }
                } else {
                    let quads: Vec<Quadrilateral> = rects
                        .into_iter()
                        .filter_map(|[x0, y0, x1, y1]| {
                            let r = Rect::from_ltrb(x0, y0, x1, y1)?;
                            Some(Quadrilateral::from(r))
                        })
                        .collect();
                    if !quads.is_empty() {
                        page.add_annotation(Annotation::from(
                            LinkAnnotation::new_with_quad_points(quads, target),
                        ));
                    }
                }
            }
        }

        let mut surface = page.surface();
        let mut text_tagged = false;
        let mut active_fill: Option<[u8; 3]> = None;
        let mut stroke_is_none = false;
        let close_text_tag = |surface: &mut Surface<'_>, text_tagged: &mut bool| {
            if *text_tagged {
                surface.end_tagged();
                *text_tagged = false;
            }
        };

        for item in self.current_page.items.drain(..) {
            match item {
                DrawItem::Begin(group) => {
                    close_text_tag(&mut surface, &mut text_tagged);
                    self.tag_stack.push(group);
                }
                DrawItem::End => {
                    close_text_tag(&mut surface, &mut text_tagged);
                    let group = self.tag_stack.pop().expect("balanced PDF structure");
                    if let Some(parent) = self.tag_stack.last_mut() {
                        parent.push(group);
                    } else {
                        self.tag_tree.push(group);
                    }
                }
                DrawItem::Glyphs {
                    x,
                    baseline_y,
                    face_id,
                    size,
                    color,
                    text,
                    glyphs,
                } => {
                    if glyphs.is_empty() {
                        continue;
                    }
                    let font = self.catalog.font(face_id).krilla.clone();
                    if !stroke_is_none {
                        surface.set_stroke(None);
                        stroke_is_none = true;
                    }
                    if active_fill != Some(color) {
                        surface.set_fill(Some(Fill {
                            paint: rgb_color(color).into(),
                            ..Default::default()
                        }));
                        active_fill = Some(color);
                    }
                    if !text_tagged {
                        self.tag_stack
                            .last_mut()
                            .expect("content inside a block")
                            .push(surface.start_tagged(ContentTag::Other));
                        text_tagged = true;
                    }
                    surface.draw_glyphs(
                        Point::from_xy(x, baseline_y),
                        &glyphs,
                        font,
                        &text,
                        size,
                        false,
                    );
                }
                DrawItem::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    width,
                    color,
                } => {
                    close_text_tag(&mut surface, &mut text_tagged);
                    let mut pb = PathBuilder::new();
                    pb.move_to(x0, y0);
                    pb.line_to(x1, y1);
                    if let Some(path) = pb.finish() {
                        surface.set_fill(None);
                        active_fill = None;
                        surface.set_stroke(Some(Stroke {
                            paint: rgb_color(color).into(),
                            width,
                            ..Default::default()
                        }));
                        stroke_is_none = false;
                        surface.start_tagged(ContentTag::Artifact(ArtifactType::Other));
                        surface.draw_path(&path);
                        surface.end_tagged();
                    }
                }
                DrawItem::Picture {
                    x,
                    y,
                    width,
                    height,
                    picture,
                } => {
                    close_text_tag(&mut surface, &mut text_tagged);
                    let Some(size) = Size::from_wh(width, height) else {
                        continue;
                    };
                    self.tag_stack
                        .last_mut()
                        .expect("content inside a block")
                        .push(surface.start_tagged(ContentTag::Other));
                    match picture.kind {
                        PictureKind::Raster { image, .. } => {
                            surface.push_transform(&Transform::from_translate(x, y));
                            surface.draw_image(image, size);
                            surface.pop();
                        }
                        PictureKind::Svg { tree, filters, .. } => {
                            surface.push_transform(&Transform::from_translate(x, y));
                            svg_render::draw_svg(
                                &mut surface,
                                &tree,
                                &filters,
                                size,
                                &mut self.svg_fonts,
                            );
                            surface.pop();
                        }
                    }
                    surface.end_tagged();
                    active_fill = None;
                    stroke_is_none = false;
                }
            }
        }
        close_text_tag(&mut surface, &mut text_tagged);

        // Centered page number in bottom margin when it fits cleanly below the content area.
        let num_font = self.catalog.font(self.num_face_id);
        let num_y = (self.page_h - self.margin_pt * 0.5).min(self.page_h - 8.0);
        let num_top = num_y - num_font.ascent_em * BODY_SIZE;
        if num_top >= self.content_bottom + 2.0 {
            let num_text = (page_idx + 1).to_string();
            let (num_glyphs, num_adv_em) = num_font.shape(&num_text, false);
            if !num_glyphs.is_empty() {
                let num_w = num_adv_em * BODY_SIZE;
                let num_x = (self.page_w - num_w) * 0.5;
                let font = num_font.krilla.clone();
                surface.set_stroke(None);
                surface.set_fill(Some(Fill {
                    paint: rgb_color(COLOR_TEXT).into(),
                    ..Default::default()
                }));
                surface.start_tagged(ContentTag::Artifact(ArtifactType::Footer));
                surface.draw_glyphs(
                    Point::from_xy(num_x, num_y),
                    &num_glyphs,
                    font,
                    &num_text,
                    BODY_SIZE,
                    false,
                );
                surface.end_tagged();
            }
        }

        surface.finish();
        page.finish();
    }

    fn begin_group(&mut self, group: TagGroup) {
        if !self.dry_run {
            self.current_page.items.push(DrawItem::Begin(group));
        }
    }

    fn end_group(&mut self) {
        if !self.dry_run {
            self.current_page.items.push(DrawItem::End);
        }
    }

    fn alloc_link_id(&mut self) -> usize {
        let id = self.next_link_id;
        self.next_link_id += 1;
        id
    }

    fn page_idx(&self) -> usize {
        self.cur_page_idx
    }

    fn page_mut(&mut self) -> &mut PageContent {
        &mut self.current_page
    }

    fn new_page(&mut self) {
        if !self.dry_run {
            let end_y = self.cur_y;
            let bars: Vec<(f32, f32)> = self
                .quote_bars
                .iter()
                .filter(|b| end_y > b.start_y)
                .map(|b| (b.x, b.start_y))
                .collect();
            for (x, sy) in bars {
                self.current_page.items.push(DrawItem::Line {
                    x0: x,
                    y0: sy,
                    x1: x,
                    y1: end_y,
                    width: 2.0,
                    color: COLOR_QUOTE_BORDER,
                });
            }
            self.flush_current_page();
        }
        self.cur_page_idx += 1;
        self.cur_y = self.content_top;
        self.at_top = true;
        for bar in &mut self.quote_bars {
            bar.start_y = self.content_top;
        }
    }

    fn add_gap(&mut self, gap: f32) {
        if !self.at_top {
            self.cur_y += gap;
        }
    }

    fn ensure_space(&mut self, needed: f32) {
        if !self.at_top && self.cur_y + needed > self.content_bottom {
            self.new_page();
        }
    }

    fn rich_segments(
        &mut self,
        text: &RichText,
        base_size: f32,
        base_color: [u8; 3],
        base_bold: bool,
    ) -> Vec<InlineSegment> {
        let mut out = Vec::with_capacity(text.spans.len());
        let mut link_ids: HashMap<u32, (usize, LinkDest)> = HashMap::new();
        for span in &text.spans {
            let value = &text.text[span.range.clone()];
            if value.is_empty() {
                continue;
            }
            let value = normalize_rich_tabs(value);
            let is_code = span.style & CODE != 0;
            let bold = base_bold || (span.style & BOLD != 0);
            let italic = span.style & ITALIC != 0;
            let strike = span.style & STRIKE != 0;
            let link = span.link.and_then(|idx| {
                if let Some(existing) = link_ids.get(&idx) {
                    return Some(existing.clone());
                }
                let dest = match text.links.get(idx as usize)? {
                    Link::Url(url) => target(url, &self.headings)?,
                    Link::Footnote(label) => LinkDest::Anchor(footnote_key(label)),
                };
                let id = self.alloc_link_id();
                #[cfg(test)]
                if !self.dry_run {
                    self.emitted_links.push(dest.clone());
                }
                let entry = (id, dest);
                link_ids.insert(idx, entry.clone());
                Some(entry)
            });
            let color = if link.is_some() {
                COLOR_LINK
            } else {
                base_color
            };
            let size = if is_code {
                CODE_SIZE * (base_size / BODY_SIZE)
            } else {
                base_size
            };
            out.push(InlineSegment {
                text: value.into_owned(),
                style: FontStyle {
                    mono: is_code,
                    bold,
                    italic,
                },
                size,
                color,
                strike,
                y_offset: 0.0,
                link,
            });
        }
        out
    }

    fn measure_piece(&mut self, style: FontStyle, size: f32, text: &str) -> f32 {
        if text.is_ascii() {
            let face_id = self.catalog.primary_face(style);
            return self.catalog.font(face_id).measure_em(text) * size;
        }
        let mut width = 0.0f32;
        for (face_id, chunk) in split_font_runs(&mut self.catalog, style, text) {
            width += self.catalog.font(face_id).measure_em(&chunk) * size;
        }
        width
    }

    fn wrap_segments(
        &mut self,
        segments: &[InlineSegment],
        max_width: f32,
        base_line_height: f32,
        preserve_spaces: bool,
    ) -> Vec<WrappedLine> {
        let has_newline = segments.iter().any(|s| s.text.contains('\n'));
        if !has_newline {
            let mut visual_lines = Vec::new();
            self.wrap_hard_line(
                segments,
                max_width,
                base_line_height,
                preserve_spaces,
                &mut visual_lines,
            );
            return visual_lines;
        }

        // Split into hard lines on '\n'.
        let mut hard_lines: Vec<Vec<InlineSegment>> = vec![Vec::new()];
        for seg in segments {
            let mut parts = seg.text.split('\n').peekable();
            while let Some(part) = parts.next() {
                if !part.is_empty() {
                    let mut s = seg.clone();
                    s.text = part.to_owned();
                    hard_lines.last_mut().unwrap().push(s);
                }
                if parts.peek().is_some() {
                    hard_lines.push(Vec::new());
                }
            }
        }

        let mut visual_lines = Vec::new();
        for hard_line in hard_lines {
            self.wrap_hard_line(
                &hard_line,
                max_width,
                base_line_height,
                preserve_spaces,
                &mut visual_lines,
            );
        }
        visual_lines
    }

    fn wrap_hard_line(
        &mut self,
        hard_line: &[InlineSegment],
        max_width: f32,
        base_line_height: f32,
        preserve_spaces: bool,
        visual_lines: &mut Vec<WrappedLine>,
    ) {
        if hard_line.is_empty() {
            visual_lines.push(WrappedLine {
                runs: Vec::new(),
                strikes: Vec::new(),
                links: Vec::new(),
                width: 0.0,
                ascent: base_line_height * 0.72,
                height: base_line_height,
            });
            return;
        }
        let para_level = paragraph_bidi_level(hard_line);
        let mut current: Vec<InlineSegment> = Vec::new();
        let mut cur_w = 0.0f32;

        for unit in collect_line_units(hard_line) {
            match unit {
                LineUnit::Whitespace(seg, tok) => {
                    if !preserve_spaces && current.is_empty() {
                        continue;
                    }
                    let tok_w = self.measure_piece(seg.style, seg.size, tok);
                    if preserve_spaces && cur_w > 0.0 && cur_w + tok_w > max_width {
                        let line_segs = std::mem::take(&mut current);
                        visual_lines.push(self.build_visual_line_owned(
                            line_segs,
                            base_line_height,
                            para_level,
                        ));
                        cur_w = 0.0;
                    }
                    push_segment_text(&mut current, seg, tok);
                    cur_w += tok_w;
                }
                LineUnit::Word(parts) => {
                    let word_w: f32 = parts
                        .iter()
                        .map(|(seg, tok)| self.measure_piece(seg.style, seg.size, tok))
                        .sum();
                    if cur_w > 0.0
                        && cur_w + word_w > max_width
                        && !(preserve_spaces && is_whitespace_only(&current))
                    {
                        if !preserve_spaces {
                            trim_trailing_spaces(&mut current);
                        }
                        if !current.is_empty() {
                            let line_segs = std::mem::take(&mut current);
                            visual_lines.push(self.build_visual_line_owned(
                                line_segs,
                                base_line_height,
                                para_level,
                            ));
                            cur_w = 0.0;
                        }
                    }
                    if cur_w + word_w > max_width {
                        // Break oversized word at grapheme cluster boundaries.
                        for (seg, tok) in parts {
                            let mut piece = String::new();
                            let mut piece_w = 0.0f32;
                            for g in tok.graphemes(true) {
                                let gw = self.measure_piece(seg.style, seg.size, g);
                                if (!piece.is_empty() || !current.is_empty())
                                    && cur_w + piece_w + gw > max_width
                                {
                                    if !piece.is_empty() {
                                        push_segment_text(&mut current, seg, &piece);
                                        piece.clear();
                                    }
                                    let line_segs = std::mem::take(&mut current);
                                    visual_lines.push(self.build_visual_line_owned(
                                        line_segs,
                                        base_line_height,
                                        para_level,
                                    ));
                                    cur_w = 0.0;
                                    piece_w = 0.0;
                                }
                                piece.push_str(g);
                                piece_w += gw;
                            }
                            if !piece.is_empty() {
                                push_segment_text(&mut current, seg, &piece);
                                cur_w += piece_w;
                            }
                        }
                    } else {
                        for (seg, tok) in parts {
                            push_segment_text(&mut current, seg, tok);
                        }
                        cur_w += word_w;
                    }
                }
            }
        }
        if !preserve_spaces {
            trim_trailing_spaces(&mut current);
        }
        if !current.is_empty() || visual_lines.is_empty() {
            visual_lines.push(self.build_visual_line_owned(current, base_line_height, para_level));
        }
    }

    fn build_visual_line(
        &mut self,
        segments: &[InlineSegment],
        base_line_height: f32,
    ) -> WrappedLine {
        let mut merged: Vec<InlineSegment> = Vec::with_capacity(segments.len());
        for seg in segments {
            push_segment_text(&mut merged, seg, &seg.text);
        }
        let para_level = paragraph_bidi_level(&merged);
        self.build_visual_line_owned(merged, base_line_height, para_level)
    }

    fn build_visual_line_owned(
        &mut self,
        merged: Vec<InlineSegment>,
        base_line_height: f32,
        para_level: Option<Level>,
    ) -> WrappedLine {
        if self.dry_run {
            let mut max_ascent = 0.0f32;
            let mut max_descent = 0.0f32;
            for seg in &merged {
                if seg.text.is_ascii() {
                    let face_id = self.catalog.primary_face(seg.style);
                    let font = self.catalog.font(face_id);
                    let asc = font.ascent_em * seg.size;
                    let desc = (-font.descent_em).max(0.0) * seg.size;
                    max_ascent = max_ascent.max(asc + seg.y_offset.max(0.0));
                    max_descent = max_descent.max(desc);
                } else {
                    for (face_id, _) in split_font_runs(&mut self.catalog, seg.style, &seg.text) {
                        let font = self.catalog.font(face_id);
                        let asc = font.ascent_em * seg.size;
                        let desc = (-font.descent_em).max(0.0) * seg.size;
                        max_ascent = max_ascent.max(asc + seg.y_offset.max(0.0));
                        max_descent = max_descent.max(desc);
                    }
                }
            }
            let natural_h = max_ascent + max_descent;
            let height = base_line_height.max(natural_h + 2.0);
            let ascent = if max_ascent > 0.0 {
                max_ascent.max(height * 0.72)
            } else {
                height * 0.72
            };
            return WrappedLine {
                runs: Vec::new(),
                strikes: Vec::new(),
                links: Vec::new(),
                width: 0.0,
                ascent,
                height,
            };
        }

        // Handle RTL bidi reordering if the paragraph is RTL or the line has RTL chars.
        let has_rtl = para_level.is_some_and(|l| l.is_rtl())
            || merged
                .iter()
                .any(|s| !s.text.is_ascii() && s.text.chars().any(is_rtl_char));

        let ordered_runs: Vec<(InlineSegment, bool)> = if has_rtl {
            let full_text: String = merged.iter().map(|s| s.text.as_str()).collect();
            reorder_bidi_segments(&merged, &full_text, para_level)
        } else {
            merged.into_iter().map(|s| (s, false)).collect()
        };

        let mut runs = Vec::new();
        let mut strikes = Vec::new();
        let mut links = Vec::new();
        let mut cur_x = 0.0f32;
        let mut max_ascent = 0.0f32;
        let mut max_descent = 0.0f32;

        for (seg, rtl) in ordered_runs {
            let seg_x0 = cur_x;
            let mut font_runs = split_font_runs(&mut self.catalog, seg.style, &seg.text);
            if rtl {
                font_runs.reverse();
            }
            for (face_id, chunk) in font_runs {
                let font = self.catalog.font(face_id);
                let (glyphs, adv_em) = font.shape(&chunk, rtl);
                let width = adv_em * seg.size;
                let asc = font.ascent_em * seg.size;
                let desc = (-font.descent_em).max(0.0) * seg.size;
                max_ascent = max_ascent.max(asc + seg.y_offset.max(0.0));
                max_descent = max_descent.max(desc);
                if seg.strike && width > 0.0 {
                    strikes.push(StrikeSpan {
                        x0: cur_x,
                        x1: cur_x + width,
                        y_above_baseline: font.strikeout_pos_em * seg.size + seg.y_offset,
                        thickness: (font.strikeout_size_em * seg.size).max(0.5),
                        color: seg.color,
                    });
                }
                runs.push(GlyphRun {
                    x_offset: cur_x,
                    y_offset: seg.y_offset,
                    face_id,
                    size: seg.size,
                    color: seg.color,
                    text: chunk,
                    glyphs,
                });
                cur_x += width;
            }
            if let Some((link_id, dest)) = seg.link
                && cur_x > seg_x0
            {
                links.push(LineLinkSpan {
                    link_id,
                    dest,
                    x0: seg_x0,
                    x1: cur_x,
                });
            }
        }

        let natural_h = max_ascent + max_descent;
        let height = base_line_height.max(natural_h + 2.0);
        let ascent = if max_ascent > 0.0 {
            max_ascent.max(height * 0.72)
        } else {
            height * 0.72
        };

        WrappedLine {
            runs,
            strikes,
            links,
            width: cur_x,
            ascent,
            height,
        }
    }

    fn commit_pending_dests(&mut self) {
        for (key, x) in std::mem::take(&mut self.pending_dests) {
            let dest = XyzDestination::new(self.page_idx(), Point::from_xy(x, self.cur_y));
            self.destinations.entry(key).or_insert(dest);
        }
    }

    // Pagination can move the first block of a list item or footnote. Place
    // markers and destinations only once the page for that block is known.
    fn draw_markers(&mut self) {
        self.commit_pending_dests();
        for (line, x) in std::mem::take(&mut self.pending_markers) {
            let width = line.width;
            self.draw_wrapped_line_owned(line, x, width, Align::Left);
        }
    }

    fn draw_wrapped_line_owned(
        &mut self,
        line: WrappedLine,
        left_x: f32,
        align_width: f32,
        align: Align,
    ) {
        if self.dry_run {
            return;
        }
        let shift = match align {
            Align::Center => ((align_width - line.width) * 0.5).max(0.0),
            Align::Right => (align_width - line.width).max(0.0),
            _ => 0.0,
        };
        let x0 = left_x + shift;
        let top_y = self.cur_y;
        let baseline_y = top_y + line.ascent;

        for run in line.runs {
            #[cfg(test)]
            self.emitted_texts.push(run.text.clone());
            self.page_mut().items.push(DrawItem::Glyphs {
                x: x0 + run.x_offset,
                baseline_y: baseline_y - run.y_offset,
                face_id: run.face_id,
                size: run.size,
                color: run.color,
                text: run.text,
                glyphs: run.glyphs,
            });
        }
        for s in line.strikes {
            let y = baseline_y - s.y_above_baseline;
            self.page_mut().items.push(DrawItem::Line {
                x0: x0 + s.x0,
                y0: y,
                x1: x0 + s.x1,
                y1: y,
                width: s.thickness,
                color: s.color,
            });
        }
        for l in line.links {
            self.page_mut().links.push(PageLinkRect {
                link_id: l.link_id,
                dest: l.dest,
                rect: [x0 + l.x0, top_y, x0 + l.x1, top_y + line.height],
            });
        }
    }

    fn draw_wrapped_line(
        &mut self,
        line: &WrappedLine,
        left_x: f32,
        align_width: f32,
        align: Align,
    ) {
        if self.dry_run {
            return;
        }
        let shift = match align {
            Align::Center => ((align_width - line.width) * 0.5).max(0.0),
            Align::Right => (align_width - line.width).max(0.0),
            _ => 0.0,
        };
        let x0 = left_x + shift;
        let top_y = self.cur_y;
        let baseline_y = top_y + line.ascent;

        for run in &line.runs {
            #[cfg(test)]
            self.emitted_texts.push(run.text.clone());
            self.page_mut().items.push(DrawItem::Glyphs {
                x: x0 + run.x_offset,
                baseline_y: baseline_y - run.y_offset,
                face_id: run.face_id,
                size: run.size,
                color: run.color,
                text: run.text.clone(),
                glyphs: run.glyphs.clone(),
            });
        }
        for s in &line.strikes {
            let y = baseline_y - s.y_above_baseline;
            self.page_mut().items.push(DrawItem::Line {
                x0: x0 + s.x0,
                y0: y,
                x1: x0 + s.x1,
                y1: y,
                width: s.thickness,
                color: s.color,
            });
        }
        for l in &line.links {
            self.page_mut().links.push(PageLinkRect {
                link_id: l.link_id,
                dest: l.dest.clone(),
                rect: [x0 + l.x0, top_y, x0 + l.x1, top_y + line.height],
            });
        }
    }

    fn emit_wrapped_lines(
        &mut self,
        lines: Vec<WrappedLine>,
        left_x: f32,
        avail_width: f32,
        align: Align,
    ) {
        for line in lines {
            let height = line.height;
            self.ensure_space(height);
            self.draw_markers();
            self.draw_wrapped_line_owned(line, left_x, avail_width, align);
            self.cur_y += height;
            self.at_top = false;
        }
    }

    fn picture_height_pt(&self, pic: &Picture, avail_width: f32) -> f32 {
        let width_f64 = media::display_width_pt(
            pic,
            self.opts.paper,
            self.opts.margin,
            f64::from(avail_width),
        );
        (width_f64 * pic.height / pic.width) as f32
    }

    fn emit_prefix_keeping_with(
        &mut self,
        prefix: Vec<InlineSegment>,
        left_x: f32,
        avail_width: f32,
        follow_h: f32,
    ) {
        let wrapped = self.wrap_segments(&prefix, avail_width, BODY_LINE_HEIGHT, false);
        let prefix_h: f32 = wrapped.iter().map(|l| l.height).sum();
        self.ensure_space(prefix_h + follow_h);
        self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
    }

    fn emit_picture(
        &mut self,
        pic: Picture,
        alt: &str,
        dest: Option<LinkDest>,
        left_x: f32,
        avail_width: f32,
    ) {
        let width_f64 = media::display_width_pt(
            &pic,
            self.opts.paper,
            self.opts.margin,
            f64::from(avail_width),
        );
        let width = width_f64 as f32;
        let height = (width_f64 * pic.height / pic.width) as f32;

        self.ensure_space(height);
        self.draw_markers();
        if !self.dry_run {
            #[cfg(test)]
            self.emitted_pictures.push((width_f64, pic.clone()));
            let x = left_x + ((avail_width - width) * 0.5).max(0.0);
            let y = self.cur_y;
            self.begin_group(TagGroup::new(Tag::Figure(Some(alt.to_owned()))));
            self.page_mut().items.push(DrawItem::Picture {
                x,
                y,
                width,
                height,
                picture: pic,
            });
            self.end_group();
            if let Some(d) = dest {
                let link_id = self.alloc_link_id();
                #[cfg(test)]
                self.emitted_links.push(d.clone());
                self.page_mut().links.push(PageLinkRect {
                    link_id,
                    dest: d,
                    rect: [x, y, x + width, y + height],
                });
            }
        }
        self.cur_y += height;
        self.at_top = false;
    }

    fn emit_code(&mut self, code: &str, highlights: &[Highlight], left_x: f32, avail_width: f32) {
        let trimmed = code.strip_suffix('\n').unwrap_or(code);
        let mut line_start = 0usize;
        let mut hl_idx = 0usize;

        for raw_line in trimmed.split('\n') {
            let line_end = line_start + raw_line.len();
            while hl_idx < highlights.len() && highlights[hl_idx].range.end <= line_start {
                hl_idx += 1;
            }
            let mut segs = Vec::new();
            let mut pos = line_start;
            let mut i = hl_idx;
            while i < highlights.len() && highlights[i].range.start < line_end {
                let h = &highlights[i];
                let s = h.range.start.max(line_start);
                let e = h.range.end.min(line_end);
                if s > pos {
                    segs.push(InlineSegment {
                        text: trimmed[pos..s].to_owned(),
                        style: FontStyle {
                            mono: true,
                            bold: false,
                            italic: false,
                        },
                        size: CODE_SIZE,
                        color: COLOR_TEXT,
                        strike: false,
                        y_offset: 0.0,
                        link: None,
                    });
                }
                if e > s {
                    segs.push(InlineSegment {
                        text: trimmed[s..e].to_owned(),
                        style: FontStyle {
                            mono: true,
                            bold: false,
                            italic: false,
                        },
                        size: CODE_SIZE,
                        color: token_color(h.tok),
                        strike: false,
                        y_offset: 0.0,
                        link: None,
                    });
                    pos = e;
                }
                i += 1;
            }
            if pos < line_end {
                segs.push(InlineSegment {
                    text: trimmed[pos..line_end].to_owned(),
                    style: FontStyle {
                        mono: true,
                        bold: false,
                        italic: false,
                    },
                    size: CODE_SIZE,
                    color: COLOR_TEXT,
                    strike: false,
                    y_offset: 0.0,
                    link: None,
                });
            }

            // Keep highlight byte ranges in the original source. Tab stops
            // span adjacent tokens, so expand only after slicing the line.
            if raw_line.contains('\t') {
                let mut column = 0;
                for seg in &mut segs {
                    let mut expanded = String::new();
                    for g in seg.text.graphemes(true) {
                        if g == "\t" {
                            let spaces = 4 - column % 4;
                            expanded.push_str(&" ".repeat(spaces));
                            column += spaces;
                        } else {
                            expanded.push_str(g);
                            column += 1;
                        }
                    }
                    seg.text = expanded;
                }
            }
            let wrapped = if segs.is_empty() {
                vec![WrappedLine {
                    runs: Vec::new(),
                    strikes: Vec::new(),
                    links: Vec::new(),
                    width: 0.0,
                    ascent: CODE_LINE_HEIGHT * 0.75,
                    height: CODE_LINE_HEIGHT,
                }]
            } else {
                self.wrap_segments(&segs, avail_width, CODE_LINE_HEIGHT, true)
            };
            self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
            line_start = line_end + 1;
        }
    }

    fn measure_rich_cell(
        &mut self,
        cell: &RichText,
        base_bold: bool,
        max_word_w: f32,
        min_w: &mut f32,
        max_w: &mut f32,
    ) {
        let mut single_line = 0.0f32;
        let mut cur_line = 0.0f32;
        let mut longest_word = 0.0f32;
        for span in &cell.spans {
            let value = &cell.text[span.range.clone()];
            if value.is_empty() {
                continue;
            }
            let value = normalize_rich_tabs(value);
            let is_code = span.style & CODE != 0;
            let style = FontStyle {
                mono: is_code,
                bold: base_bold || (span.style & BOLD != 0),
                italic: span.style & ITALIC != 0,
            };
            let size = if is_code { CODE_SIZE } else { BODY_SIZE };
            for (tok, is_ws) in TokenIter::new(&value) {
                if tok == "\n" {
                    single_line = single_line.max(cur_line);
                    cur_line = 0.0;
                    continue;
                }
                let w = self.measure_piece(style, size, tok);
                cur_line += w;
                if !is_ws {
                    longest_word = longest_word.max(w);
                }
            }
        }
        single_line = single_line.max(cur_line);
        *max_w = (*max_w).max(single_line + TABLE_INSET * 2.0 + 1.0);
        *min_w = (*min_w).max(longest_word.min(max_word_w) + TABLE_INSET * 2.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_table(
        &mut self,
        aligns: &[Align],
        header: &[RichText],
        rows: &[Vec<RichText>],
        left_x: f32,
        avail_width: f32,
        prefix: Option<Vec<InlineSegment>>,
    ) {
        let prefix_lines =
            prefix.map(|p| self.wrap_segments(&p, avail_width, BODY_LINE_HEIGHT, false));
        let prefix_h: f32 = prefix_lines
            .as_ref()
            .map_or(0.0, |lines| lines.iter().map(|l| l.height).sum());
        let ncols = header
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if ncols == 0 {
            if let Some(lines) = prefix_lines {
                self.emit_wrapped_lines(lines, left_x, avail_width, Align::Left);
            }
            return;
        }

        // Measure intrinsic min and natural max column widths directly over
        // the parsed cells without buffering segments or wrapped rows.
        let mut max_w = vec![TABLE_INSET * 2.0 + 12.0; ncols];
        let mut min_w = vec![TABLE_INSET * 2.0 + 12.0; ncols];
        let max_word_w = avail_width / ncols as f32;
        for (c, cell) in header.iter().enumerate() {
            self.measure_rich_cell(cell, true, max_word_w, &mut min_w[c], &mut max_w[c]);
        }
        for row in rows {
            for (c, cell) in row.iter().enumerate() {
                self.measure_rich_cell(cell, false, max_word_w, &mut min_w[c], &mut max_w[c]);
            }
        }

        let col_widths = distribute_columns(&min_w, &max_w, avail_width);
        let table_width: f32 = col_widths.iter().sum();

        let wrap_rich_row =
            |this: &mut Self, row: &[RichText], bold: bool| -> (Vec<Vec<WrappedLine>>, f32) {
                let mut cells = Vec::with_capacity(ncols);
                let mut max_h = BODY_LINE_HEIGHT;
                for (c, &col_w) in col_widths.iter().enumerate() {
                    let inner_w = (col_w - TABLE_INSET * 2.0).max(4.0);
                    let lines = if let Some(cell) = row.get(c) {
                        let segs = this.rich_segments(cell, BODY_SIZE, COLOR_TEXT, bold);
                        if segs.is_empty() {
                            Vec::new()
                        } else {
                            this.wrap_segments(&segs, inner_w, BODY_LINE_HEIGHT, false)
                        }
                    } else {
                        Vec::new()
                    };
                    let h: f32 = lines.iter().map(|l| l.height).sum();
                    max_h = max_h.max(h);
                    cells.push(lines);
                }
                (cells, max_h + TABLE_INSET * 2.0)
            };

        let draw_row_slice = |this: &mut Self,
                              cells: &[Vec<WrappedLine>],
                              ranges: &[(usize, usize)],
                              row_h: f32,
                              draw_top_border: bool,
                              is_header: bool| {
            this.draw_markers();
            this.begin_group(TagGroup::new(Tag::TR));
            let row_y = this.cur_y;
            if !this.dry_run {
                if draw_top_border {
                    this.page_mut().items.push(DrawItem::Line {
                        x0: left_x,
                        y0: row_y,
                        x1: left_x + table_width,
                        y1: row_y,
                        width: 0.5,
                        color: COLOR_TABLE_STROKE,
                    });
                }
                this.page_mut().items.push(DrawItem::Line {
                    x0: left_x,
                    y0: row_y + row_h,
                    x1: left_x + table_width,
                    y1: row_y + row_h,
                    width: 0.5,
                    color: COLOR_TABLE_STROKE,
                });
            }
            let mut cx = left_x;
            for c in 0..=ncols {
                if !this.dry_run {
                    this.page_mut().items.push(DrawItem::Line {
                        x0: cx,
                        y0: row_y,
                        x1: cx,
                        y1: row_y + row_h,
                        width: 0.5,
                        color: COLOR_TABLE_STROKE,
                    });
                }
                if c < ncols {
                    let inner_w = (col_widths[c] - TABLE_INSET * 2.0).max(1.0);
                    let align = aligns.get(c).copied().unwrap_or(Align::Left);
                    this.begin_group(if is_header {
                        TagGroup::new(Tag::TH(TableHeaderScope::Column))
                    } else {
                        TagGroup::new(Tag::TD)
                    });
                    let (start, end) = ranges[c];
                    let mut ly = row_y + TABLE_INSET;
                    for line in &cells[c][start..end] {
                        this.cur_y = ly;
                        this.draw_wrapped_line(line, cx + TABLE_INSET, inner_w, align);
                        ly += line.height;
                    }
                    this.end_group();
                    cx += col_widths[c];
                }
            }
            this.end_group();
            this.cur_y = row_y + row_h;
            this.at_top = false;
        };

        let (mut header_cells, header_h) = wrap_rich_row(self, header, true);
        let header_ranges: Vec<(usize, usize)> =
            header_cells.iter().map(|c| (0, c.len())).collect();
        let page_content_h = self.content_bottom - self.content_top;
        let can_repeat_header = header_h < page_content_h * 0.6;
        let repeat_header_h = if can_repeat_header { header_h } else { 0.0 };

        let min_row_slice_h = |cells: &[Vec<WrappedLine>], offsets: &[usize]| -> f32 {
            let line_h = cells
                .iter()
                .enumerate()
                .filter_map(|(c, col)| col.get(offsets[c]).map(|l| l.height))
                .fold(0.0f32, f32::max)
                .max(BODY_LINE_HEIGHT);
            line_h + TABLE_INSET * 2.0
        };

        let emit_one_row = |this: &mut Self,
                            header_cells: &[Vec<WrappedLine>],
                            cells: &[Vec<WrappedLine>],
                            row_h: f32,
                            is_header: bool| {
            // Fast path: the entire row fits on the current page.
            if this.cur_y + row_h <= this.content_bottom {
                let full: Vec<(usize, usize)> = cells.iter().map(|c| (0, c.len())).collect();
                draw_row_slice(this, cells, &full, row_h, false, is_header);
                return;
            }
            // If the whole row fits on a fresh page (below the repeated header),
            // move it intact instead of splitting it.
            if !this.at_top && repeat_header_h + row_h <= page_content_h {
                this.new_page();
                if can_repeat_header {
                    draw_row_slice(this, header_cells, &header_ranges, header_h, true, true);
                }
                let full: Vec<(usize, usize)> = cells.iter().map(|c| (0, c.len())).collect();
                draw_row_slice(this, cells, &full, row_h, !can_repeat_header, is_header);
                return;
            }

            // Oversized row: split wrapped cell lines across pages and repeat
            // the header on each continuation page.
            let mut offsets = vec![0usize; ncols];
            let mut first_slice = true;
            let mut fresh_page = false;
            loop {
                let has_more = cells
                    .iter()
                    .enumerate()
                    .any(|(c, col)| offsets[c] < col.len());
                if !has_more && !first_slice {
                    break;
                }
                let need_min = min_row_slice_h(cells, &offsets);
                let mut drew_header = false;
                if !fresh_page && !this.at_top && this.cur_y + need_min > this.content_bottom {
                    this.new_page();
                    if can_repeat_header {
                        draw_row_slice(this, header_cells, &header_ranges, header_h, true, true);
                        drew_header = true;
                    }
                }
                let avail_lines_h = (this.content_bottom - this.cur_y - TABLE_INSET * 2.0).max(0.0);
                let mut ranges = Vec::with_capacity(ncols);
                let mut max_slice_lines_h = 0.0f32;
                for (c, col) in cells.iter().enumerate() {
                    let start = offsets[c];
                    let mut end = start;
                    let mut acc = 0.0f32;
                    while end < col.len() {
                        let lh = col[end].height;
                        if end > start && acc + lh > avail_lines_h {
                            break;
                        }
                        acc += lh;
                        end += 1;
                    }
                    max_slice_lines_h = max_slice_lines_h.max(acc);
                    ranges.push((start, end));
                }
                let slice_h = max_slice_lines_h.max(BODY_LINE_HEIGHT) + TABLE_INSET * 2.0;
                let draw_top = this.at_top && !drew_header;
                draw_row_slice(this, cells, &ranges, slice_h, draw_top, is_header);
                for (c, &(_, end)) in ranges.iter().enumerate() {
                    offsets[c] = end;
                }
                first_slice = false;
                let remaining = cells
                    .iter()
                    .enumerate()
                    .any(|(c, col)| offsets[c] < col.len());
                if remaining {
                    this.new_page();
                    if can_repeat_header {
                        draw_row_slice(this, header_cells, &header_ranges, header_h, true, true);
                    }
                    fresh_page = true;
                } else {
                    break;
                }
            }
        };

        // Wrap only the first body row upfront so we can keep the header
        // together with row 0, then stream all remaining rows one at a time.
        let first_body = rows.first().map(|row| wrap_rich_row(self, row, false));
        let zero_offsets = vec![0usize; ncols];
        let first_needed = header_h
            + first_body.as_ref().map_or(0.0, |(cells, h)| {
                if header_h + *h <= page_content_h {
                    *h
                } else {
                    min_row_slice_h(cells, &zero_offsets)
                }
            });
        if !self.at_top && self.cur_y + prefix_h + first_needed > self.content_bottom {
            self.new_page();
        }
        if let Some(lines) = prefix_lines {
            self.emit_wrapped_lines(lines, left_x, avail_width, Align::Left);
        }

        // A header taller than the printable page needs the same slicing as
        // a long body row. Such a header is never repeated.
        if header_h > page_content_h {
            let tall_header = std::mem::take(&mut header_cells);
            emit_one_row(self, &header_cells, &tall_header, header_h, true);
        } else {
            draw_row_slice(self, &header_cells, &header_ranges, header_h, true, true);
        }

        if let Some((cells, row_h)) = first_body {
            emit_one_row(self, &header_cells, &cells, row_h, false);
        }
        for row in rows.iter().skip(1) {
            let (cells, row_h) = wrap_rich_row(self, row, false);
            emit_one_row(self, &header_cells, &cells, row_h, false);
        }
    }

    fn take_preshaped(&mut self, top_level: bool, _idx: usize) -> Option<Vec<WrappedLine>> {
        if !top_level || self.dry_run {
            return None;
        }
        let mut pre = self.next_preshaped.take()?;
        if !pre.links.is_empty() {
            let mut remapped = Vec::with_capacity(pre.links.len());
            for dest in pre.links {
                let id = self.alloc_link_id();
                #[cfg(test)]
                self.emitted_links.push(dest);
                #[cfg(not(test))]
                let _ = dest;
                remapped.push(id);
            }
            for line in &mut pre.lines {
                for link in &mut line.links {
                    link.link_id = remapped[link.link_id];
                }
            }
        }
        Some(pre.lines)
    }

    fn layout_top_level(&mut self, blocks: &[Block]) {
        let left = self.content_left;
        let width = self.content_width;
        if self.dry_run || !self.enable_preshape || blocks.len() < 8 {
            self.layout_blocks(blocks, left, width, 0, None, None, false);
            return;
        }

        let eligible: Vec<usize> = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                matches!(
                    b,
                    Block::Heading { .. } | Block::Paragraph(_) | Block::Code { .. }
                )
                .then_some(i)
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(eligible.len().div_ceil(4))
            .min(MAX_PRESHAPE_THREADS);
        if eligible.len() < 12 || threads <= 1 {
            self.layout_blocks(blocks, left, width, 0, None, None, false);
            return;
        }

        let mut primary = HashMap::with_capacity(self.used_styles.len());
        for &style in &self.used_styles {
            let id = self.catalog.primary_face(style);
            primary.insert(style, (id, self.catalog.font(id).clone()));
        }

        // Single pipelined worker scope with a bounded 32-block ring buffer:
        // worker threads shape up to 32 blocks ahead while the main thread
        // streams finished pages into KrillaDocument concurrently.
        let ring = PreshapeRing::new();
        let headings = self.headings.clone();
        let headings_ref = &headings;
        let primary_ref = &primary;
        let eligible_ref = &eligible;
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some((start, end)) = ring.claim_batch(eligible_ref.len()) {
                        let mut results = Vec::with_capacity(end - start);
                        for &b_idx in &eligible_ref[start..end] {
                            results.push(try_preshape_top_block(
                                &blocks[b_idx],
                                width,
                                headings_ref,
                                primary_ref,
                            ));
                        }
                        ring.publish_batch(start, results);
                    }
                });
            }

            let mut prev_heading = false;
            let mut elig_cursor = 0usize;
            for (idx, block) in blocks.iter().enumerate() {
                if elig_cursor < eligible_ref.len() && eligible_ref[elig_cursor] == idx {
                    self.next_preshaped = ring.take_next(elig_cursor);
                    elig_cursor += 1;
                }
                prev_heading = self.layout_blocks_inner(
                    std::slice::from_ref(block),
                    left,
                    width,
                    0,
                    None,
                    None,
                    true,
                    idx > 0,
                    prev_heading,
                );
                self.next_preshaped = None;
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_blocks(
        &mut self,
        blocks: &[Block],
        left_x: f32,
        avail_width: f32,
        list_depth: usize,
        first_prefix: Option<Vec<InlineSegment>>,
        compact_gap: Option<f32>,
        top_level: bool,
    ) {
        let _ = self.layout_blocks_inner(
            blocks,
            left_x,
            avail_width,
            list_depth,
            first_prefix,
            compact_gap,
            top_level,
            false,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_blocks_inner(
        &mut self,
        blocks: &[Block],
        left_x: f32,
        avail_width: f32,
        list_depth: usize,
        mut first_prefix: Option<Vec<InlineSegment>>,
        compact_gap: Option<f32>,
        top_level: bool,
        has_preceding: bool,
        mut prev_heading: bool,
    ) -> bool {
        let gap = compact_gap.unwrap_or(BLOCK_GAP);
        for (idx, block) in blocks.iter().enumerate() {
            if (has_preceding || idx > 0) && !prev_heading {
                self.add_gap(gap);
            }
            prev_heading = false;
            // Retain one logical group across line wraps and page breaks.
            self.begin_group(match block {
                Block::Heading { level, text, .. } => TagGroup::new(Tag::Hn(
                    u16::from(*level).try_into().unwrap(),
                    Some(text.text.clone()),
                )),
                Block::Code { .. } => TagGroup::new(Tag::Code),
                Block::Quote { .. } => TagGroup::new(Tag::BlockQuote),
                Block::Footnote { .. } => TagGroup::new(Tag::Note),
                Block::List { start, .. } => TagGroup::new(Tag::L(if start.is_some() {
                    ListNumbering::Decimal
                } else {
                    ListNumbering::Disc
                })),
                Block::Table { .. } => TagGroup::new(Tag::Table),
                Block::Images(_) | Block::Math(_) | Block::Mermaid(_) => TagGroup::new(Tag::Div),
                _ => TagGroup::new(Tag::P),
            });
            match block {
                Block::Heading { level, text, slug } => {
                    let (size, above, below) = match level {
                        1 => (BODY_SIZE * 1.4, 14.0, 5.0),
                        2 => (BODY_SIZE * 1.2, 12.0, 4.5),
                        3 => (BODY_SIZE * 1.1, 10.0, 4.0),
                        _ => (BODY_SIZE, 9.0, 3.5),
                    };
                    let extra_above = if !self.at_top {
                        (above - gap).max(0.0)
                    } else {
                        0.0
                    };
                    let wrapped = if first_prefix.is_none()
                        && let Some(pre) = self.take_preshaped(top_level, idx)
                    {
                        pre
                    } else {
                        let mut segs = first_prefix.take().unwrap_or_default();
                        segs.extend(self.rich_segments(text, size, COLOR_HEADING, true));
                        let line_h = size * 1.3;
                        self.wrap_segments(&segs, avail_width, line_h, false)
                    };
                    let heading_h: f32 = wrapped.iter().map(|l| l.height).sum();
                    // Keep heading with at least one line of following content,
                    // without advancing cur_y before new_page() (which would
                    // draw an orphaned blockquote border stub on the old page).
                    if !self.at_top
                        && self.cur_y + extra_above + heading_h + below + BODY_LINE_HEIGHT
                            > self.content_bottom
                    {
                        self.new_page();
                    } else {
                        self.cur_y += extra_above;
                    }
                    let dest =
                        XyzDestination::new(self.page_idx(), Point::from_xy(left_x, self.cur_y));
                    if !slug.is_empty() {
                        self.destinations
                            .entry(slug.clone())
                            .or_insert_with(|| dest.clone());
                    }
                    if !self.dry_run {
                        self.outline.push((*level, text.text.clone(), dest));
                    }
                    self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
                    self.cur_y += below;
                    prev_heading = true;
                }
                Block::Paragraph(text) => {
                    let wrapped = if first_prefix.is_none()
                        && let Some(pre) = self.take_preshaped(top_level, idx)
                    {
                        pre
                    } else {
                        let mut segs = first_prefix.take().unwrap_or_default();
                        segs.extend(self.rich_segments(text, BODY_SIZE, COLOR_TEXT, false));
                        self.wrap_segments(&segs, avail_width, BODY_LINE_HEIGHT, false)
                    };
                    self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
                }
                Block::Rule => {
                    if let Some(prefix) = first_prefix.take() {
                        self.emit_prefix_keeping_with(prefix, left_x, avail_width, 8.0);
                    }
                    self.ensure_space(8.0);
                    self.draw_markers();
                    let y = self.cur_y + 4.0;
                    if !self.dry_run {
                        self.page_mut().items.push(DrawItem::Line {
                            x0: left_x,
                            y0: y,
                            x1: left_x + avail_width,
                            y1: y,
                            width: 0.75,
                            color: COLOR_RULE,
                        });
                    }
                    self.cur_y += 8.0;
                    self.at_top = false;
                }
                Block::Code {
                    code, highlights, ..
                } => {
                    if let Some(prefix) = first_prefix.take() {
                        self.emit_prefix_keeping_with(
                            prefix,
                            left_x,
                            avail_width,
                            CODE_LINE_HEIGHT,
                        );
                        self.emit_code(code, highlights, left_x, avail_width);
                    } else if let Some(pre) = self.take_preshaped(top_level, idx) {
                        self.emit_wrapped_lines(pre, left_x, avail_width, Align::Left);
                    } else {
                        self.emit_code(code, highlights, left_x, avail_width);
                    }
                }
                Block::Quote { callout, blocks } => {
                    let mut prefix = first_prefix.take().unwrap_or_default();
                    if let Some(kind) = callout {
                        prefix.push(InlineSegment {
                            text: format!("{kind:?} "),
                            style: FontStyle {
                                mono: false,
                                bold: true,
                                italic: false,
                            },
                            size: BODY_SIZE,
                            color: COLOR_TEXT,
                            strike: false,
                            y_offset: 0.0,
                            link: None,
                        });
                    }
                    self.ensure_space(BODY_LINE_HEIGHT);
                    let bar_x = left_x + 1.0;
                    let start_y = self.cur_y;
                    self.quote_bars.push(QuoteBar { x: bar_x, start_y });
                    let quote_x = left_x + QUOTE_INSET;
                    let quote_w = (avail_width - QUOTE_INSET).max(1.0);
                    if blocks.is_empty() {
                        if !prefix.is_empty() {
                            let wrapped =
                                self.wrap_segments(&prefix, quote_w, BODY_LINE_HEIGHT, false);
                            self.emit_wrapped_lines(wrapped, quote_x, quote_w, Align::Left);
                        }
                    } else {
                        self.layout_blocks(
                            blocks,
                            quote_x,
                            quote_w,
                            list_depth,
                            (!prefix.is_empty()).then_some(prefix),
                            Some(BLOCK_GAP),
                            false,
                        );
                    }
                    if let Some(bar) = self.quote_bars.pop()
                        && self.cur_y > bar.start_y
                    {
                        let end_y = self.cur_y;
                        if !self.dry_run {
                            self.page_mut().items.push(DrawItem::Line {
                                x0: bar.x,
                                y0: bar.start_y,
                                x1: bar.x,
                                y1: end_y,
                                width: 2.0,
                                color: COLOR_QUOTE_BORDER,
                            });
                        }
                    }
                }
                Block::Footnote { label, blocks } => {
                    self.ensure_space(BODY_LINE_HEIGHT);
                    self.pending_dests.push((footnote_key(label), left_x));
                    let mut prefix = first_prefix.take().unwrap_or_default();
                    prefix.push(InlineSegment {
                        text: label.clone(),
                        style: FontStyle {
                            mono: false,
                            bold: false,
                            italic: false,
                        },
                        size: FOOTNOTE_LABEL_SIZE,
                        color: COLOR_TEXT,
                        strike: false,
                        y_offset: FOOTNOTE_LABEL_RAISE,
                        link: None,
                    });
                    prefix.push(InlineSegment {
                        text: " ".to_owned(),
                        style: FontStyle {
                            mono: false,
                            bold: false,
                            italic: false,
                        },
                        size: BODY_SIZE,
                        color: COLOR_TEXT,
                        strike: false,
                        y_offset: 0.0,
                        link: None,
                    });
                    if blocks.is_empty() {
                        let wrapped =
                            self.wrap_segments(&prefix, avail_width, BODY_LINE_HEIGHT, false);
                        self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
                    } else {
                        self.layout_blocks(
                            blocks,
                            left_x,
                            avail_width,
                            list_depth,
                            Some(prefix),
                            Some(LIST_ITEM_GAP),
                            false,
                        );
                    }
                    self.commit_pending_dests();
                }
                Block::List { start, items } => {
                    if let Some(prefix) = first_prefix.take() {
                        self.emit_prefix_keeping_with(
                            prefix,
                            left_x,
                            avail_width,
                            BODY_LINE_HEIGHT,
                        );
                    }
                    let bullet = match list_depth % 3 {
                        0 => "•",
                        1 => "‣",
                        _ => "–",
                    };
                    let marker_width = if let Some(n) = start {
                        let last = n.saturating_add(items.len() as u64);
                        let w = self.measure_piece(
                            FontStyle {
                                mono: false,
                                bold: false,
                                italic: false,
                            },
                            BODY_SIZE,
                            &format!("{last}. "),
                        );
                        w.max(LIST_INDENT)
                    } else {
                        LIST_INDENT
                    };
                    let item_x = left_x + marker_width;
                    let item_w = (avail_width - marker_width).max(1.0);

                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            self.add_gap(LIST_ITEM_GAP);
                        }
                        self.ensure_space(BODY_LINE_HEIGHT);
                        self.begin_group(TagGroup::new(Tag::LI));
                        self.begin_group(TagGroup::new(Tag::LBody));
                        let marker = match start {
                            Some(n) => format!("{}.", n + i as u64),
                            None => bullet.to_owned(),
                        };
                        let marker_seg = vec![InlineSegment {
                            text: marker,
                            style: FontStyle {
                                mono: false,
                                bold: false,
                                italic: false,
                            },
                            size: BODY_SIZE,
                            color: COLOR_TEXT,
                            strike: false,
                            y_offset: 0.0,
                            link: None,
                        }];
                        let marker_line = self.build_visual_line(&marker_seg, BODY_LINE_HEIGHT);
                        self.pending_markers.push((marker_line, left_x));

                        let task_prefix = item.checked.map(|done| {
                            vec![InlineSegment {
                                text: if done { "[x] " } else { "[ ] " }.to_owned(),
                                style: FontStyle {
                                    mono: false,
                                    bold: false,
                                    italic: false,
                                },
                                size: BODY_SIZE,
                                color: COLOR_TEXT,
                                strike: false,
                                y_offset: 0.0,
                                link: None,
                            }]
                        });
                        if item.blocks.is_empty() {
                            if let Some(p) = task_prefix {
                                let wrapped =
                                    self.wrap_segments(&p, item_w, BODY_LINE_HEIGHT, false);
                                self.emit_wrapped_lines(wrapped, item_x, item_w, Align::Left);
                            } else {
                                self.draw_markers();
                                self.cur_y += BODY_LINE_HEIGHT;
                                self.at_top = false;
                            }
                        } else {
                            self.layout_blocks(
                                &item.blocks,
                                item_x,
                                item_w,
                                list_depth + 1,
                                task_prefix,
                                Some(LIST_ITEM_GAP),
                                false,
                            );
                            if !self.pending_markers.is_empty() {
                                self.draw_markers();
                                self.cur_y += BODY_LINE_HEIGHT;
                                self.at_top = false;
                            }
                        }
                        self.end_group();
                        self.end_group();
                    }
                }
                Block::Table {
                    aligns,
                    header,
                    rows,
                } => {
                    self.emit_table(
                        aligns,
                        header,
                        rows,
                        left_x,
                        avail_width,
                        first_prefix.take(),
                    );
                }
                Block::Math(s) | Block::Mermaid(s) => {
                    let pic = if matches!(block, Block::Math(_)) {
                        self.media.take_math(s.as_ref(), self.dry_run)
                    } else {
                        self.media.take_mermaid(s.as_ref(), self.dry_run)
                    };
                    if let Some(prefix) = first_prefix.take() {
                        let follow_h = pic.as_ref().map_or(CODE_LINE_HEIGHT, |img| {
                            self.picture_height_pt(img, avail_width)
                        });
                        self.emit_prefix_keeping_with(prefix, left_x, avail_width, follow_h);
                    }
                    if let Some(img) = pic {
                        self.emit_picture(img, s, None, left_x, avail_width);
                    } else {
                        self.emit_code(s, &[], left_x, avail_width);
                    }
                }
                Block::Images(images) => {
                    for (img_idx, image) in images.iter().enumerate() {
                        if img_idx > 0 {
                            self.add_gap(4.0);
                        }
                        let alt = if image.alt.is_empty() {
                            &image.url
                        } else {
                            &image.alt
                        };
                        let dest = image
                            .link
                            .as_deref()
                            .and_then(|url| target(url, &self.headings));
                        let pic = self.media.take_image(&image.url, self.dry_run);
                        if let Some(prefix) = first_prefix.take() {
                            let follow_h = pic.as_ref().map_or(BODY_LINE_HEIGHT, |p| {
                                self.picture_height_pt(p, avail_width)
                            });
                            self.emit_prefix_keeping_with(prefix, left_x, avail_width, follow_h);
                        }
                        if let Some(pic) = pic {
                            self.emit_picture(pic, alt, dest, left_x, avail_width);
                        } else {
                            let link = dest.map(|d| {
                                let id = self.alloc_link_id();
                                #[cfg(test)]
                                if !self.dry_run {
                                    self.emitted_links.push(d.clone());
                                }
                                (id, d)
                            });
                            let color = if link.is_some() {
                                COLOR_LINK
                            } else {
                                COLOR_TEXT
                            };
                            let segs = vec![InlineSegment {
                                text: format!("[Image: {alt}]"),
                                style: FontStyle {
                                    mono: false,
                                    bold: false,
                                    italic: false,
                                },
                                size: BODY_SIZE,
                                color,
                                strike: false,
                                y_offset: 0.0,
                                link,
                            }];
                            let wrapped =
                                self.wrap_segments(&segs, avail_width, BODY_LINE_HEIGHT, false);
                            self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
                        }
                    }
                    if let Some(prefix) = first_prefix.take() {
                        let wrapped =
                            self.wrap_segments(&prefix, avail_width, BODY_LINE_HEIGHT, false);
                        self.emit_wrapped_lines(wrapped, left_x, avail_width, Align::Left);
                    }
                }
            }
            self.end_group();
        }
        prev_heading
    }

    fn finalize_krilla(mut self) -> KrillaDocument {
        self.flush_current_page();
        debug_assert!(self.tag_stack.is_empty());
        self.krilla_doc.set_tag_tree(self.tag_tree);
        if !self.outline.is_empty() {
            self.krilla_doc.set_outline(build_outline(&self.outline));
        }
        self.krilla_doc
    }

    #[cfg(test)]
    fn finish(mut self) -> RenderedDocument {
        self.flush_current_page();
        debug_assert!(self.tag_stack.is_empty());
        self.krilla_doc.set_tag_tree(self.tag_tree);
        if !self.outline.is_empty() {
            self.krilla_doc.set_outline(build_outline(&self.outline));
        }
        RenderedDocument {
            krilla_doc: self.krilla_doc,
            pages: self.pages,
            destinations: self.destinations,
            outline: self.outline,
            page_h: self.page_h,
            margin_pt: self.margin_pt,
            catalog: self.catalog,
            emitted_pictures: self.emitted_pictures,
            emitted_links: self.emitted_links,
            emitted_texts: self.emitted_texts,
        }
    }
}

/// Streams a parsed Markdown document directly into a PDF byte buffer,
/// dropping layout state, fonts, and the AST before final PDF serialization.
pub fn export_pdf(doc: Document, opts: &Options) -> Result<Vec<u8>, String> {
    let krilla_doc = {
        let mut layouter = Layouter::new(&doc, opts);
        layouter.run_dry_pass_if_needed(&doc.blocks);
        layouter.layout_top_level(&doc.blocks);
        layouter.finalize_krilla()
    };
    drop(doc);
    media::clear_scratch_pool();
    krilla_doc.finish().map_err(|e| format!("{e:?}"))
}

#[cfg(test)]
pub fn document(doc: &Document, opts: &Options) -> RenderedDocument {
    let mut layouter = Layouter::new(doc, opts);
    layouter.run_dry_pass_if_needed(&doc.blocks);
    layouter.layout_top_level(&doc.blocks);
    layouter.finish()
}

fn push_segment_text(target: &mut Vec<InlineSegment>, template: &InlineSegment, text: &str) {
    if let Some(last) = target.last_mut()
        && last.style == template.style
        && (last.size - template.size).abs() < 1e-4
        && last.color == template.color
        && last.strike == template.strike
        && (last.y_offset - template.y_offset).abs() < 1e-4
        && last.link.as_ref().map(|l| l.0) == template.link.as_ref().map(|l| l.0)
    {
        last.text.push_str(text);
        return;
    }
    let mut s = template.clone();
    s.text = text.to_owned();
    target.push(s);
}

struct TokenIter<'a> {
    rest: &'a str,
}

impl<'a> TokenIter<'a> {
    fn new(s: &'a str) -> Self {
        Self { rest: s }
    }
}

fn is_breaking_whitespace(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\u{00a0}' | '\u{2007}' | '\u{202f}')
}

impl<'a> Iterator for TokenIter<'a> {
    type Item = (&'a str, bool);

    fn next(&mut self) -> Option<Self::Item> {
        let mut chars = self.rest.char_indices();
        let (_, first) = chars.next()?;
        let is_ws = is_breaking_whitespace(first);
        let end = chars
            .find(|(_, ch)| is_breaking_whitespace(*ch) != is_ws)
            .map_or(self.rest.len(), |(idx, _)| idx);
        let tok = &self.rest[..end];
        self.rest = &self.rest[end..];
        Some((tok, is_ws))
    }
}

fn is_whitespace_only(segments: &[InlineSegment]) -> bool {
    segments
        .iter()
        .all(|s| s.text.chars().all(char::is_whitespace))
}

fn trim_trailing_spaces(segments: &mut Vec<InlineSegment>) {
    while let Some(last) = segments.last_mut() {
        let trimmed = last.text.trim_end_matches(is_breaking_whitespace);
        if trimmed.is_empty() {
            segments.pop();
        } else {
            last.text.truncate(trimmed.len());
            break;
        }
    }
}

fn is_rtl_char(ch: char) -> bool {
    matches!(
        bidi_class(ch),
        BidiClass::R | BidiClass::AL | BidiClass::RLE | BidiClass::RLO | BidiClass::RLI
    )
}

fn paragraph_bidi_level(hard_line: &[InlineSegment]) -> Option<Level> {
    if !hard_line
        .iter()
        .any(|s| !s.text.is_ascii() && s.text.chars().any(is_rtl_char))
    {
        return None;
    }
    let full_text: String = hard_line.iter().map(|s| s.text.as_str()).collect();
    BidiInfo::new(&full_text, None)
        .paragraphs
        .first()
        .map(|p| p.level)
}

fn reorder_bidi_segments(
    segments: &[InlineSegment],
    full_text: &str,
    para_level: Option<Level>,
) -> Vec<(InlineSegment, bool)> {
    let bidi = BidiInfo::new(full_text, para_level);
    let Some(para) = bidi.paragraphs.first() else {
        return segments.iter().cloned().map(|s| (s, false)).collect();
    };
    let (levels, runs) = bidi.visual_runs(para, 0..full_text.len());
    // Map byte positions in `full_text` back to segments.
    let mut seg_ranges: Vec<(usize, usize, &InlineSegment)> = Vec::with_capacity(segments.len());
    let mut offset = 0usize;
    for seg in segments {
        let end = offset + seg.text.len();
        seg_ranges.push((offset, end, seg));
        offset = end;
    }

    let mut out = Vec::new();
    for run in runs {
        let rtl = levels.get(run.start).is_some_and(|lvl| lvl.is_rtl());
        let mut pieces: Vec<InlineSegment> = Vec::new();
        for &(s_start, s_end, seg) in &seg_ranges {
            let lo = run.start.max(s_start);
            let hi = run.end.min(s_end);
            if lo < hi {
                let mut piece = seg.clone();
                piece.text = full_text[lo..hi].to_owned();
                pieces.push(piece);
            }
        }
        if rtl {
            pieces.reverse();
        }
        for piece in pieces {
            out.push((piece, rtl));
        }
    }
    out
}

fn split_font_runs(
    catalog: &mut FontCatalog,
    style: FontStyle,
    text: &str,
) -> Vec<(usize, String)> {
    if text.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() {
        return vec![(catalog.primary_face(style), text.to_owned())];
    }
    let mut runs: Vec<(usize, String)> = Vec::new();
    let mut cur_face: Option<usize> = None;
    let mut cur_text = String::new();

    for grapheme in text.graphemes(true) {
        // Choose face using the first non-control, non-whitespace base char in
        // the grapheme cluster so combining marks and emoji ZWJ stay together.
        let base_ch = grapheme
            .chars()
            .find(|c| !c.is_control() && !c.is_whitespace())
            .or_else(|| grapheme.chars().next())
            .unwrap_or(' ');
        let face_id = if base_ch.is_whitespace() || base_ch.is_control() {
            cur_face.unwrap_or_else(|| catalog.primary_face(style))
        } else {
            catalog.face_for_char(style, base_ch)
        };
        if cur_face == Some(face_id) {
            cur_text.push_str(grapheme);
        } else {
            if let Some(prev) = cur_face
                && !cur_text.is_empty()
            {
                runs.push((prev, std::mem::take(&mut cur_text)));
            }
            cur_face = Some(face_id);
            cur_text.push_str(grapheme);
        }
    }
    if let Some(face) = cur_face
        && !cur_text.is_empty()
    {
        runs.push((face, cur_text));
    }
    runs
}

fn distribute_columns(min_w: &[f32], max_w: &[f32], avail_width: f32) -> Vec<f32> {
    let n = max_w.len();
    let sum_max: f32 = max_w.iter().sum();
    if sum_max <= avail_width {
        return max_w.to_vec();
    }
    let sum_min: f32 = min_w.iter().sum();
    if sum_min >= avail_width {
        let scale = avail_width / sum_min.max(1.0);
        return min_w.iter().map(|w| (w * scale).max(1.0)).collect();
    }
    let extra_avail = avail_width - sum_min;
    let extra_want: f32 = (0..n).map(|i| (max_w[i] - min_w[i]).max(0.0)).sum();
    if extra_want <= 0.0 {
        return min_w.to_vec();
    }
    (0..n)
        .map(|i| min_w[i] + ((max_w[i] - min_w[i]).max(0.0) / extra_want) * extra_avail)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::{DEFAULT_BODY_FONT, DEFAULT_MONO_FONT};
    use mdview_core::markdown::parse_editor;
    use std::path::Path;

    fn sample(base: &Path, src: &str) -> RenderedDocument {
        document(
            &parse_editor(src),
            &Options {
                base: base.into(),
                font: DEFAULT_BODY_FONT.into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 20,
                paper: "a4",
            },
        )
    }

    #[test]
    fn code_tabs_use_visual_stops() {
        let doc = sample(Path::new("."), "~~~\n\tgo\na\tb\nabcde\tx\ty\n~~~~");
        assert_eq!(doc.emitted_texts, ["    go", "a   b", "abcde   x   y"]);
    }

    #[test]
    fn rich_text_tabs_render_as_spaces_without_missing_glyphs() {
        let mut src = String::from(
            "# Head\ting\n\nPara\tgraph and `inline\tcode`.\n\n- list\titem\n\n> quote\ttext\n\n| A\tB | C |\n|---|---|\n| 1\t2 | 3 |\n\n",
        );
        // Include enough top-level paragraphs to exercise parallel preshaping too.
        for i in 0..12 {
            src.push_str(&format!("Pre\tshaped {i}.\n\n"));
        }
        let doc = sample(Path::new("."), &src);
        assert!(!doc.emitted_texts.iter().any(|t| t.contains('\t')));
        for page in &doc.pages {
            for item in &page.items {
                if let DrawItem::Glyphs { glyphs, text, .. } = item {
                    assert!(
                        glyphs.iter().all(|g| g.glyph_id.to_u32() != 0),
                        "missing glyph in {text:?}"
                    );
                }
            }
        }
        let joined = doc.emitted_texts.join(" ");
        for expected in [
            "Head ing",
            "Para graph",
            "inline code",
            "list item",
            "quote text",
            "A B",
            "1 2",
            "Pre shaped 0.",
        ] {
            assert!(joined.contains(expected), "{expected}: {joined}");
        }
        doc.into_pdf().unwrap();
    }

    #[test]
    fn rtl_multi_font_runs_lay_out_right_to_left() {
        // `—` is covered by the bundled serif face while Arabic text uses a
        // fallback face, forcing a single RTL bidi run to split across fonts.
        let doc = sample(Path::new("."), "مرحبا — بالعالم\n\nمرحبا (123) بالعالم");
        let x_of = |needle: &str| {
            doc.pages[0]
                .items
                .iter()
                .find_map(|item| match item {
                    DrawItem::Glyphs { x, text, .. } if text.contains(needle) => Some(*x),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing run containing {needle:?}"))
        };
        assert!(
            x_of("مرحبا") > x_of("بالعالم"),
            "RTL first word should be to the right of second word: {} vs {}",
            x_of("مرحبا"),
            x_of("بالعالم")
        );
        doc.into_pdf().unwrap();
    }

    #[test]
    fn wrapped_rtl_paragraph_keeps_rtl_base_direction_on_continuation_lines() {
        let src = "مرحبا بالعالم هذا نص عربي طويل جدا لكي يلتف الى السطر الثاني ثم نضع كلمة EnglishWord في بداية السطر الثاني وبعدها كلام عربي اضافي هنا";
        let doc = sample(Path::new("."), src);
        let (eng_x, eng_y) = doc.pages[0]
            .items
            .iter()
            .find_map(|item| match item {
                DrawItem::Glyphs {
                    x,
                    baseline_y,
                    text,
                    ..
                } if text.contains("EnglishWord") => Some((*x, *baseline_y)),
                _ => None,
            })
            .expect("EnglishWord run exists");
        let arabic_same_line_x = doc.pages[0]
            .items
            .iter()
            .find_map(|item| match item {
                DrawItem::Glyphs {
                    x,
                    baseline_y,
                    text,
                    ..
                } if (*baseline_y - eng_y).abs() < 1.0 && text.contains("بداية") => Some(*x),
                _ => None,
            })
            .expect("Arabic continuation on same line as EnglishWord");
        assert!(
            eng_x > arabic_same_line_x,
            "RTL continuation line should place leading EnglishWord to the right of following Arabic: {eng_x} vs {arabic_same_line_x}"
        );
        doc.into_pdf().unwrap();
    }

    #[test]
    fn empty_callouts_footnotes_and_list_quotes_render_without_overlap() {
        let doc = sample(
            Path::new("."),
            "> [!NOTE]\n\n1. > [!NOTE]\n2. next item\n\n- >\n- second item\n\nSee[^b].\n\n[^b]:\n",
        );
        let items = &doc.pages[0].items;
        // Both standalone and list callout emit "Note" (plus quote border), and empty footnote emits "b".
        assert_eq!(
            items
                .iter()
                .filter(|i| matches!(i, DrawItem::Glyphs { text, .. } if text == "Note"))
                .count(),
            2
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i, DrawItem::Glyphs { text, .. } if text == "b"))
        );
        let y_of = |needle: &str| {
            items
                .iter()
                .find_map(|i| match i {
                    DrawItem::Glyphs {
                        baseline_y, text, ..
                    } if text == needle => Some(*baseline_y),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {needle:?}"))
        };
        assert!(
            y_of("2.") >= y_of("1.") + BODY_LINE_HEIGHT,
            "ordered list markers overlapped: 1.={} 2.={}",
            y_of("1."),
            y_of("2.")
        );
        let bullets: Vec<f32> = items
            .iter()
            .filter_map(|i| match i {
                DrawItem::Glyphs {
                    baseline_y, text, ..
                } if text == "•" => Some(*baseline_y),
                _ => None,
            })
            .collect();
        assert_eq!(bullets.len(), 2);
        assert!(
            bullets[1] >= bullets[0] + BODY_LINE_HEIGHT,
            "unordered list markers overlapped: {:?}",
            bullets
        );
        doc.into_pdf().unwrap();
    }

    #[test]
    fn indented_long_code_line_preserves_indent_without_blank_line() {
        let long = "X".repeat(100);
        let single = format!("```txt\nbefore\n    {long}\nafter\n```\n");
        let doc = sample(Path::new("."), &single);
        assert_eq!(doc.emitted_texts.len(), 4, "{:?}", doc.emitted_texts);
        assert_eq!(doc.emitted_texts[0], "before");
        assert!(
            doc.emitted_texts[1].starts_with("    XXXX"),
            "lost indentation: {:?}",
            doc.emitted_texts
        );
        assert_eq!(
            format!("{}{}", doc.emitted_texts[1], doc.emitted_texts[2]),
            format!("    {long}")
        );
        assert_eq!(doc.emitted_texts[3], "after");
        doc.into_pdf().unwrap();

        // Also exercise the parallel preshape path (>= 12 top-level blocks).
        let mut many = String::new();
        for i in 0..12 {
            many.push_str(&format!("Paragraph {i}.\n\n"));
        }
        many.push_str(&single);
        let doc_many = sample(Path::new("."), &many);
        let tail = &doc_many.emitted_texts[doc_many.emitted_texts.len() - 4..];
        assert_eq!(tail[0], "before");
        assert!(tail[1].starts_with("    XXXX"), "{tail:?}");
        assert_eq!(tail[3], "after");
        doc_many.into_pdf().unwrap();
    }

    #[test]
    fn line_wrapping_keeps_styled_words_and_trailing_punctuation_together() {
        let lines_of = |doc: &RenderedDocument| -> Vec<String> {
            let mut by_y: Vec<(f32, String)> = Vec::new();
            for item in &doc.pages[0].items {
                if let DrawItem::Glyphs {
                    baseline_y, text, ..
                } = item
                {
                    if let Some((_, line)) = by_y
                        .last_mut()
                        .filter(|(y, _)| (*y - *baseline_y).abs() < 1.0)
                    {
                        line.push_str(text);
                    } else {
                        by_y.push((*baseline_y, text.clone()));
                    }
                }
            }
            by_y.into_iter().map(|(_, s)| s).collect()
        };

        let link_md = format!(
            "{}iiiiiiiii [example link](https://example.com).\n",
            "word ".repeat(15)
        );
        let doc_link = sample(Path::new("."), &link_md);
        let lines = lines_of(&doc_link);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[1], "link.", "trailing period was orphaned: {lines:?}");
        doc_link.into_pdf().unwrap();

        let bold_md = format!("{}un**break**able\n", "word ".repeat(17));
        let doc_bold = sample(Path::new("."), &bold_md);
        let lines = lines_of(&doc_bold);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[1], "unbreakable",
            "word split at inline style boundary: {lines:?}"
        );
        doc_bold.into_pdf().unwrap();

        // Also verify the parallel preshape path (>= 12 top-level blocks).
        let mut many = String::new();
        for i in 0..12 {
            many.push_str(&format!("Paragraph {i}.\n\n"));
        }
        many.push_str(&link_md);
        many.push('\n');
        many.push_str(&bold_md);
        let doc_many = sample(Path::new("."), &many);
        let lines = lines_of(&doc_many);
        assert!(lines.iter().any(|l| l == "link."), "{lines:?}");
        assert!(lines.iter().any(|l| l == "unbreakable"), "{lines:?}");
        doc_many.into_pdf().unwrap();
    }

    #[test]
    fn non_breaking_spaces_keep_adjacent_words_together() {
        let lines_of = |doc: &RenderedDocument| -> Vec<String> {
            let mut by_y: Vec<(f32, String)> = Vec::new();
            for item in &doc.pages[0].items {
                if let DrawItem::Glyphs {
                    baseline_y, text, ..
                } = item
                {
                    if let Some((_, line)) = by_y
                        .last_mut()
                        .filter(|(y, _)| (*y - *baseline_y).abs() < 1.0)
                    {
                        line.push_str(text);
                    } else {
                        by_y.push((*baseline_y, text.clone()));
                    }
                }
            }
            by_y.into_iter().map(|(_, s)| s).collect()
        };

        let nbsp_md = format!("{}aaaaaa 100\u{00a0}km\n", "word ".repeat(16));
        let doc_nbsp = sample(Path::new("."), &nbsp_md);
        let lines = lines_of(&doc_nbsp);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[1], "100\u{00a0}km",
            "NBSP split across lines: {lines:?}"
        );
        doc_nbsp.into_pdf().unwrap();

        let nnbsp_md = format!("{}Bonjour\u{202f}!\n", "word ".repeat(17));
        let doc_nnbsp = sample(Path::new("."), &nnbsp_md);
        let lines = lines_of(&doc_nnbsp);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[1], "Bonjour\u{202f}!",
            "NNBSP split across lines: {lines:?}"
        );
        doc_nnbsp.into_pdf().unwrap();
    }

    #[test]
    fn small_margins_omit_colliding_page_numbers() {
        use flate2::read::ZlibDecoder;
        use std::io::Read;

        let has_footer_artifact = |pdf: &[u8]| -> bool {
            let mut cursor = 0;
            while let Some(pos) = pdf[cursor..].windows(7).position(|w| w == b"stream\n") {
                let start = cursor + pos + 7;
                let Some(end_rel) = pdf[start..].windows(9).position(|w| w == b"endstream") else {
                    break;
                };
                let data = &pdf[start..start + end_rel];
                let mut out = Vec::new();
                if ZlibDecoder::new(data).read_to_end(&mut out).is_ok()
                    && out.windows(7).any(|w| w == b"/Footer")
                {
                    return true;
                }
                cursor = start + end_rel + 9;
            }
            false
        };

        let parsed = parse_editor("Hello world.\n");
        let zero_pdf = export_pdf(
            parse_editor("Hello world.\n"),
            &Options {
                base: ".".into(),
                font: DEFAULT_BODY_FONT.into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 0,
                paper: "a4",
            },
        )
        .unwrap();
        assert!(
            !has_footer_artifact(&zero_pdf),
            "0mm margin should omit page number that collides with content"
        );

        let default_pdf = export_pdf(
            parsed,
            &Options {
                base: ".".into(),
                font: DEFAULT_BODY_FONT.into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 20,
                paper: "a4",
            },
        )
        .unwrap();
        assert!(
            has_footer_artifact(&default_pdf),
            "20mm margin should keep the footer page number"
        );
    }

    #[test]
    fn multi_span_link_quad_points_are_counterclockwise() {
        let doc = sample(
            Path::new("."),
            "[foo **bar** *baz*](https://example.com/multi)",
        );
        let pdf = doc.into_pdf().unwrap();
        let raw = String::from_utf8_lossy(&pdf);
        let start = raw.find("/QuadPoints [").expect("QuadPoints present") + "/QuadPoints [".len();
        let end = raw[start..].find(']').expect("closing bracket");
        let nums: Vec<f32> = raw[start..start + end]
            .split_whitespace()
            .map(|n| n.parse::<f32>().unwrap())
            .collect();
        assert!(!nums.is_empty() && nums.len().is_multiple_of(8));
        for q in nums.as_chunks::<8>().0 {
            let (x1, y1, x2, y2, x3, y3, x4, y4) = (q[0], q[1], q[2], q[3], q[4], q[5], q[6], q[7]);
            // Counterclockwise in PDF Y-up coordinates: BL -> BR -> TR -> TL.
            assert!(x1 < x2, "expected x1 < x2 in {q:?}");
            assert!((y1 - y2).abs() < 1e-2, "expected y1 == y2 in {q:?}");
            assert!(y2 < y3, "expected bottom y < top y in {q:?}");
            assert!((x2 - x3).abs() < 1e-2, "expected x2 == x3 in {q:?}");
            assert!((y3 - y4).abs() < 1e-2, "expected y3 == y4 in {q:?}");
            assert!((x4 - x1).abs() < 1e-2, "expected x4 == x1 in {q:?}");
        }
    }

    #[test]
    fn footnotes_link_to_distinct_definitions() {
        let doc = sample(
            Path::new("."),
            "See[^NOTE] and [heading](#note) and [^STRASSE]\n\n# Note\n\n[^note]: Details.\n\n[^Straße]: More.",
        );
        assert_eq!(doc.destinations.len(), 3);
        assert_eq!(doc.pages[0].links.len(), 3);
        assert_ne!(doc.pages[0].links[0].dest, doc.pages[0].links[2].dest);
        assert_ne!(doc.pages[0].links[0].dest, doc.pages[0].links[1].dest);
        for link in &doc.pages[0].links {
            let LinkDest::Anchor(key) = &link.dest else {
                panic!()
            };
            assert!(doc.destinations.contains_key(key));
        }
        doc.into_pdf().unwrap();
    }

    #[test]
    fn list_marker_follows_heading_to_next_page() {
        let doc = sample(
            Path::new("."),
            &format!(
                "{}\n1. # Item title\n\n   Item body.",
                "Padding text.\n".repeat(45)
            ),
        );
        let page_of = |word| {
            doc.pages
                .iter()
                .position(|page| {
                    page.items
                        .iter()
                        .any(|i| matches!(i, DrawItem::Glyphs {text, ..} if text == word))
                })
                .unwrap()
        };
        assert_eq!(page_of("1."), page_of("Item title"));
    }

    #[test]
    fn footnote_destination_follows_heading_to_next_page() {
        let src = format!(
            "See[^fn].\n\n{}[^fn]: # Footnote Heading\n\nFootnote body.\n",
            "Padding line.\n\n".repeat(29)
        );
        let doc = sample(Path::new("."), &src);
        let heading_page = doc
            .pages
            .iter()
            .position(|page| {
                page.items.iter().any(
                    |i| matches!(i, DrawItem::Glyphs { text, .. } if text == "Footnote Heading"),
                )
            })
            .expect("heading exists");
        assert_eq!(heading_page, 1);
        let pdf = doc.into_pdf().unwrap();
        let raw = String::from_utf8_lossy(&pdf);
        let pages: Vec<&str> = raw
            .match_indices("/Type /Page\n")
            .filter_map(|(pos, _)| {
                let prefix = &raw[..pos];
                let obj_pos = prefix.rfind(" 0 obj")?;
                prefix[..obj_pos].split_whitespace().last()
            })
            .collect();
        assert_eq!(pages.len(), 2);
        let dest_ref_start =
            raw.find("(footnote:fn) ").expect("footnote dest in /Dests") + "(footnote:fn) ".len();
        let dest_obj_id = raw[dest_ref_start..]
            .split_whitespace()
            .next()
            .expect("dest object id");
        let needle = format!("\n{dest_obj_id} 0 obj\n");
        let obj_pos = raw.find(&needle).expect("dest object definition");
        let obj_body = &raw[obj_pos + needle.len()..];
        let end_pos = obj_body.find("endobj").unwrap();
        let dest_body = &obj_body[..end_pos];
        assert!(
            dest_body.contains(&format!("[{} 0 R /XYZ", pages[heading_page])),
            "expected destination on page {heading_page} (obj {}), got {dest_body}",
            pages[heading_page]
        );
    }

    #[test]
    fn footnote_and_task_prefixes_stay_with_following_images_and_tables() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(200, 200, image::Rgb([200, 50, 50]))
            .save(dir.path().join("tall.png"))
            .unwrap();

        let fn_img = sample(
            dir.path(),
            &format!(
                "See[^fn].\n\n{}[^fn]: ![tall](tall.png)\n",
                "Padding line.\n\n".repeat(28)
            ),
        );
        let pic_page = fn_img
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Picture { .. }))
            })
            .unwrap();
        let label_page = fn_img
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Glyphs { text, .. } if text == "fn"))
            })
            .unwrap();
        assert_eq!(label_page, pic_page);
        fn_img.into_pdf().unwrap();

        let task_img = sample(
            dir.path(),
            &format!(
                "{}- [x] ![tall](tall.png)\n",
                "Padding line.\n\n".repeat(25)
            ),
        );
        let pic_page = task_img
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Picture { .. }))
            })
            .unwrap();
        let check_page = task_img
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Glyphs { text, .. } if text.contains("[x]")))
            })
            .unwrap();
        assert_eq!(check_page, pic_page);
        task_img.into_pdf().unwrap();

        let fn_tbl = sample(
            dir.path(),
            &format!(
                "See[^tb].\n\n{}[^tb]: | H1 | H2 |\n    |---|---|\n    | A | B |\n",
                "Padding line.\n\n".repeat(29)
            ),
        );
        let tbl_page = fn_tbl
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Glyphs { text, .. } if text == "H1"))
            })
            .unwrap();
        let tb_page = fn_tbl
            .pages
            .iter()
            .position(|p| {
                p.items
                    .iter()
                    .any(|i| matches!(i, DrawItem::Glyphs { text, .. } if text == "tb"))
            })
            .unwrap();
        assert_eq!(tb_page, tbl_page);
        fn_tbl.into_pdf().unwrap();
    }

    #[test]
    fn blockquote_heading_at_page_break_leaves_no_orphan_border_stub() {
        let doc = sample(
            Path::new("."),
            &format!(
                "{}> # Quote Heading\n>\n> Quote body.\n",
                "Padding line.\n\n".repeat(30)
            ),
        );
        assert_eq!(doc.pages.len(), 2);
        assert!(
            !doc.pages[0]
                .items
                .iter()
                .any(|i| matches!(i, DrawItem::Line { color, .. } if *color == COLOR_QUOTE_BORDER)),
            "page 1 should not have an orphaned blockquote border stub"
        );
        assert!(
            doc.pages[1]
                .items
                .iter()
                .any(|i| matches!(i, DrawItem::Line { color, .. } if *color == COLOR_QUOTE_BORDER)),
            "page 2 should have the blockquote border"
        );
        doc.into_pdf().unwrap();
    }

    #[test]
    fn header_exactly_filling_page_keeps_top_border() {
        let doc = parse_editor("| A | B |\n|---|---|\n| 1 | 2 |");
        let opts = Options {
            base: ".".into(),
            font: DEFAULT_BODY_FONT.into(),
            mono: DEFAULT_MONO_FONT.into(),
            margin: 0,
            paper: "a4",
        };
        let mut layout = Layouter::new(&doc, &opts);
        layout.content_bottom = BODY_LINE_HEIGHT + 2.0 * TABLE_INSET;
        layout.layout_blocks(&doc.blocks, 0., layout.content_width, 0, None, None, false);
        let rendered = layout.finish();
        assert_eq!(rendered.pages.len(), 2);
        for page in &rendered.pages {
            assert!(page.items.iter().any(|item| matches!(item,
                DrawItem::Line { y0, y1, .. } if *y0 == 0. && *y1 == 0.
            )));
        }
    }

    #[test]
    fn tall_header_stays_inside_printable_area() {
        let doc = sample(
            Path::new("."),
            &format!(
                "| {}FINALHEADER | B |\n|---|---|\n| ENDROW | C |",
                "label ".repeat(950)
            ),
        );
        let mut text = String::new();
        for page in &doc.pages {
            for item in &page.items {
                if let DrawItem::Glyphs {
                    baseline_y,
                    text: run,
                    ..
                } = item
                {
                    assert!(*baseline_y <= doc.page_h - doc.margin_pt);
                    text.push_str(run);
                }
            }
        }
        assert_eq!(text.matches("label").count(), 950);
        assert!(text.contains("FINALHEADER") && text.contains("ENDROW"));
        for page in &doc.pages {
            assert!(page.items.iter().any(|item| matches!(item,
                DrawItem::Line { y0, y1, .. } if *y0 == doc.margin_pt && y0 == y1
            )));
        }
        let pdf = doc.into_pdf().unwrap();
        let tags = String::from_utf8_lossy(&pdf);
        assert!(tags.matches("/S /TH").count() >= 4);
        assert_eq!(tags.matches("/S /TD").count(), 2);
    }

    #[test]
    fn avif_still_is_embedded() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("red.avif"),
            include_bytes!("../assets/red.avif"),
        )
        .unwrap();
        let mut compatible = *include_bytes!("../assets/red.avif");
        compatible[8..12].copy_from_slice(b"mif1");
        compatible[16..20].copy_from_slice(b"avif");
        std::fs::write(dir.path().join("compatible.avif"), compatible).unwrap();
        let doc = sample(
            dir.path(),
            "![red](red.avif)\n\n![also red](compatible.avif)",
        );
        assert_eq!(doc.emitted_pictures.len(), 2);
        let picture = &doc.emitted_pictures[0].1;
        let pixels = image::load_from_memory(picture.raw_bytes())
            .unwrap()
            .into_rgba8();
        assert_eq!(pixels.dimensions(), (16, 16));
        let [red, green, blue, alpha] = pixels.get_pixel(0, 0).0;
        assert!(red > 240 && green < 10 && blue < 10 && alpha == 255);
        doc.into_pdf().unwrap();
    }

    #[test]
    fn links_and_code_survive_export() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        let token = "abcdef".repeat(30);
        let doc = sample(
            dir.path(),
            &format!(
                "[![b](b.png)](https://example.org)\n\n[![remote](https://example.org/b.png)](https://example.org/runs)\n\n[Go](#Section) [nested](#section-1) [missing](#absent)\n\n## Section\n\n> - parent\n>   ## Section\n\n`{token}`\n\n```txt\n{token}\n```"
            ),
        );
        assert!(
            doc.emitted_links
                .contains(&LinkDest::Url("https://example.org".into()))
        );
        assert!(
            doc.emitted_links
                .contains(&LinkDest::Url("https://example.org/runs".into()))
        );
        assert_eq!(
            doc.emitted_links
                .iter()
                .filter(|d| matches!(d, LinkDest::Anchor(_)))
                .count(),
            2
        );
        assert_eq!(doc.destinations.len(), 2);
        assert!(
            !doc.emitted_links
                .iter()
                .any(|d| matches!(d, LinkDest::Anchor(s) if s == "absent"))
        );
        assert!(!doc.emitted_texts.iter().any(|t| t.contains('\u{200b}')));
        assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn print_document_preserves_text_and_embeds_local_images() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(160, 90, image::Rgb([0, 128, 128]))
            .save(dir.path().join("a b.png"))
            .unwrap();
        let doc = sample(
            dir.path(),
            "# Guía de imágenes\n\n**Saludos** desde Bogotá. *Texto* ~~viejo~~ `<b>` [web](https://example.org)\n\n![foto](a%20b.png)\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n> Una cita\n\n3. primero\n4. segundo\n\n---\n\n```txt\n<&>\n```\n\n$$x^2$$\n\n```mermaid\nflowchart TD\n A --> B\n```",
        );
        let joined: String = doc.emitted_texts.join(" ");
        for fragment in [
            "Guía de imágenes",
            "Saludos",
            "Texto",
            "viejo",
            "<b>",
            "2",
            "Una cita",
            "3.",
            "<&>",
        ] {
            assert!(joined.contains(fragment), "{fragment}: {joined}");
        }
        assert_eq!(doc.emitted_pictures.len(), 3);
        assert!((doc.emitted_pictures[0].0 - 120.0).abs() < 0.01);
        assert!(
            doc.emitted_links
                .contains(&LinkDest::Url("https://example.org".into()))
        );
        assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));

        let doc = sample(
            dir.path(),
            "![missing](https://example.org/test.png)\n\n[unsafe](javascript:alert)",
        );
        let joined: String = doc.emitted_texts.join(" ");
        assert!(joined.contains("[Image: missing]"));
        assert!(doc.emitted_links.is_empty());
        assert!(doc.emitted_pictures.is_empty());
    }

    #[test]
    fn embedded_images_constrain_both_dimensions_and_preserve_density() {
        let dir = tempfile::tempdir().unwrap();
        for (w, h, width, expected) in [
            (321, 40, 240.75, (321, 40)),
            (1200, 25, 450., (1200, 25)),
            (1500, 100, 450., (1200, 80)),
            (100, 2000, 30., (80, 1600)),
            (200, 1600, 75., (200, 1600)),
            (200, 100, 150., (200, 100)),
        ] {
            image::RgbImage::new(w, h)
                .save(dir.path().join("test.png"))
                .unwrap();
            let doc = sample(dir.path(), "![test](test.png)");
            let (got_w, pic) = &doc.emitted_pictures[0];
            assert!((got_w - width).abs() < 0.01, "{w}x{h}: {got_w} vs {width}");
            let img = image::load_from_memory(pic.raw_bytes()).unwrap();
            assert_eq!((img.width(), img.height()), expected);
        }
    }

    #[test]
    fn small_jpeg_is_embedded_without_png_reencode_and_corrupt_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let jpg_path = dir.path().join("photo.jpg");
        image::RgbImage::from_pixel(120, 80, image::Rgb([30, 120, 200]))
            .save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .unwrap();
        let original = std::fs::read(&jpg_path).unwrap();
        let doc = sample(dir.path(), "![photo](photo.jpg)");
        assert_eq!(doc.emitted_pictures.len(), 1);
        assert_eq!(doc.emitted_pictures[0].1.raw_bytes(), original.as_slice());
        assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));

        // A valid JPEG header followed by truncated/corrupt data falls back.
        let bad_path = dir.path().join("broken.jpg");
        std::fs::write(&bad_path, &original[..16]).unwrap();
        let bad = sample(dir.path(), "![broken](broken.jpg)");
        assert!(bad.emitted_texts.join(" ").contains("[Image: broken]"));
        assert!(bad.emitted_pictures.is_empty());
    }

    #[test]
    fn svg_scales_to_printable_area_and_broken_images_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagram.svg");
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="200"><rect width="100" height="100"/></svg>"#,
        )
        .unwrap();
        let doc_md = parse_editor("![diagram](diagram.svg)");
        let mut opts = Options {
            base: dir.path().into(),
            font: DEFAULT_BODY_FONT.into(),
            mono: DEFAULT_MONO_FONT.into(),
            margin: 70,
            paper: "a4",
        };
        let rendered = document(&doc_md, &opts);
        assert!((rendered.emitted_pictures[0].0 - 198.425).abs() < 0.01);
        assert_eq!(rendered.emitted_pictures.len(), 1);
        opts.paper = "us-letter";
        let letter = document(&doc_md, &opts);
        assert!((letter.emitted_pictures[0].0 - 215.149).abs() < 0.01);
        std::fs::write(path, "invalid").unwrap();
        let broken = document(&doc_md, &opts);
        assert!(broken.emitted_texts.join(" ").contains("[Image: diagram]"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_images_never_resolve_to_lookalike_local_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("https:/example.org");
        std::fs::create_dir_all(&folder).unwrap();
        image::RgbImage::new(10, 10)
            .save(folder.join("photo.png"))
            .unwrap();
        let doc = sample(dir.path(), "![remote](https://example.org/photo.png)");
        let url = format!("/{}", folder.join("photo.png").display());
        assert!(media::local(dir.path(), &url).is_none());
        assert!(doc.emitted_texts.join(" ").contains("[Image: remote]"));
        assert!(doc.emitted_pictures.is_empty());
    }

    #[test]
    fn long_unbroken_words_wrap_without_splitting_graphemes_or_altering_links() {
        let dir = tempfile::tempdir().unwrap();
        let emoji = "👩🏽‍💻";
        let word = format!("{}{}", "a".repeat(15), emoji.repeat(36));
        let url = format!("https://example.org/{}", "abcdefghij".repeat(20));
        let doc = sample(dir.path(), &format!("[{word}]({url})"));
        let combined: String = doc.emitted_texts.concat();
        assert_eq!(combined.matches(emoji).count(), 36);
        assert!(!combined.contains('\u{200b}'));
        assert!(doc.emitted_links.contains(&LinkDest::Url(url)));
        assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn mixed_case_external_links_keep_pdf_annotations() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        let doc = sample(
            dir.path(),
            "[web](HTTPS://example.org/AbC) [email](MailTo:User@example.org) [skip](file:///tmp/b) [bad](javascript:alert)\n\n[![logo](b.png)](hTtP://example.org/Logo)",
        );
        let bytes = doc.into_pdf().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert_eq!(pdf.matches("/Subtype /Link").count(), 3);
        for url in [
            "HTTPS://example.org/AbC",
            "MailTo:User@example.org",
            "hTtP://example.org/Logo",
        ] {
            assert!(pdf.contains(url), "{url}");
        }
    }

    #[test]
    fn local_svg_fonts_are_considered_even_with_ascii_markup() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("chart.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40"><text x="10" y="25" font-family="Noto Sans">Hello SVG</text></svg>"#,
        )
        .unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        for (name, expect_system) in [("chart.svg", true), ("b.png", false)] {
            let doc = sample(dir.path(), &format!("![Chart]({name})"));
            assert_eq!(doc.emitted_pictures.len(), 1);
            assert_eq!(doc.catalog.system_fonts_loaded(), expect_system, "{name}");
            assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));
        }
    }

    #[test]
    fn local_svg_reuses_the_system_catalog_loaded_for_diagrams() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("chart.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40"><text x="10" y="25" font-family="Noto Sans">Hello SVG</text></svg>"#,
        )
        .unwrap();
        let md = "```mermaid\nflowchart LR\n A --> B\n```\n\n![Chart](chart.svg)";
        let mut doc = document(
            &parse_editor(md),
            &Options {
                base: dir.path().into(),
                font: "Noto Sans".into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 20,
                paper: "a4",
            },
        );
        assert!(doc.catalog.system_fonts_loaded());
        assert_eq!(doc.catalog.system_scan_count(), 1);
        let db_before = doc.catalog.svg_fontdb();
        let pdf = doc.into_pdf().unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(db_before.len() > 8);
    }

    #[test]
    fn empty_multipage_tables_quotes_outlines_and_bidi_compile_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        // Empty document produces a valid single-page PDF.
        let empty = sample(dir.path(), "");
        assert_eq!(empty.pages.len(), 1);
        assert!(empty.into_pdf().unwrap().starts_with(b"%PDF-"));

        // Long table breaks across pages and repeats its header row.
        let mut md = String::from("# Top\n\n## Sub\n\n| Col A | Col B |\n|---|---:|\n");
        for i in 0..55 {
            md.push_str(&format!("| Row {i} | Value {i} |\n"));
        }
        md.push_str("\n> Quote start\n>\n");
        for i in 0..45 {
            md.push_str(&format!("> Quote paragraph {i}\n>\n"));
        }
        md.push_str("\nArabic: مرحبا بالعالم and CJK: 日本語\n");
        let doc = sample(dir.path(), &md);
        assert!(doc.pages.len() >= 3);
        assert_eq!(doc.outline.len(), 2);
        let pdf = doc.into_pdf().unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(
            pdf.windows(b"/Outlines".len()).any(|w| w == b"/Outlines"),
            "PDF should contain heading outlines"
        );
    }

    #[test]
    fn oversized_table_cell_splits_across_pages_with_repeated_header() {
        let dir = tempfile::tempdir().unwrap();
        let long_cell = format!(
            "{} END_OF_OVERSIZED_CELL",
            "Long wrapped table cell prose that spans well beyond a single A4 page. ".repeat(90)
        );
        let md = format!("| HeaderCol | DetailsCol |\n|---|---|\n| Item | {long_cell} |\n");
        let doc = sample(dir.path(), &md);
        assert!(
            doc.pages.len() >= 2,
            "oversized cell should split across pages, got {}",
            doc.pages.len()
        );
        let bottom = doc.page_h - doc.margin_pt;
        let mut end_marker_page = None;
        for (page_idx, page) in doc.pages.iter().enumerate() {
            // The repeated header and row slice share a single border.
            let borders = page.items.iter().filter(|item| {
                matches!(item,
                    DrawItem::Line { y0, y1, .. } if y0 == y1
                )
            });
            assert_eq!(borders.count(), 3);
            let mut page_text = String::new();
            for item in &page.items {
                if let DrawItem::Glyphs {
                    baseline_y, text, ..
                } = item
                {
                    assert!(
                        *baseline_y >= doc.margin_pt && *baseline_y <= bottom + 1.0,
                        "page {page_idx} glyph '{text}' baseline {baseline_y} outside [{}, {bottom}]",
                        doc.margin_pt
                    );
                    page_text.push_str(text);
                    page_text.push(' ');
                }
            }
            assert!(
                page_text.contains("HeaderCol") && page_text.contains("DetailsCol"),
                "page {page_idx} missing repeated table header: {page_text}"
            );
            if page_text.contains("END_OF_OVERSIZED_CELL") {
                end_marker_page = Some(page_idx);
            }
        }
        assert!(
            end_marker_page.is_some_and(|p| p >= 1),
            "end marker should land on a continuation page, got {end_marker_page:?}"
        );
        assert!(doc.into_pdf().unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn parallel_preshaping_matches_sequential_layout_and_skips_rtl_blocks() {
        let mut src = String::new();
        for i in 0..10 {
            src.push_str(&format!(
                "## Heading {i}\n\nParagraph {i} with **bold**, *italic*, `code`, and [link](https://example.org/{i}).\n\n```rust\nlet x_{i} = {i};\n```\n\n"
            ));
        }
        src.push_str("Arabic fallback: مرحبا بالعالم\n");
        let parsed = parse_editor(&src);
        let opts = Options {
            base: ".".into(),
            font: DEFAULT_BODY_FONT.into(),
            mono: DEFAULT_MONO_FONT.into(),
            margin: 20,
            paper: "a4",
        };
        let parallel_doc = document(&parsed, &opts);
        // Run the exact same document without any preshaped entries.
        let mut seq = Layouter::new(&parsed, &opts);
        seq.enable_preshape = false;
        seq.run_dry_pass_if_needed(&parsed.blocks);
        seq.layout_top_level(&parsed.blocks);
        let sequential_doc = seq.finish();

        assert_eq!(parallel_doc.pages.len(), sequential_doc.pages.len());
        assert_eq!(parallel_doc.emitted_texts, sequential_doc.emitted_texts);
        assert_eq!(parallel_doc.emitted_links, sequential_doc.emitted_links);
        assert!(parallel_doc.into_pdf().unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn streaming_export_pdf_resolves_forward_and_backward_links_and_streaming_tables() {
        let mut src = String::from("# Contents\n\n");
        for i in 0..20 {
            src.push_str(&format!("- [Section {i}](#section-{i})\n"));
        }
        src.push_str("\nSee footnote[^end].\n\n| Col 1 | Col 2 |\n|---|---|\n");
        for i in 0..45 {
            src.push_str(&format!("| Row {i} | Value {i} |\n"));
        }
        src.push('\n');
        for i in 0..20 {
            src.push_str(&format!(
                "## Section {i}\n\nParagraph {i} [back to contents](#contents).\n\n"
            ));
        }
        src.push_str("[^end]: Final footnote definition.\n");
        let parsed = parse_editor(&src);
        let opts = Options {
            base: ".".into(),
            font: DEFAULT_BODY_FONT.into(),
            mono: DEFAULT_MONO_FONT.into(),
            margin: 20,
            paper: "a4",
        };
        let pdf = export_pdf(parsed, &opts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&pdf);
        // 20 forward TOC links + 1 forward footnote link + 20 backward links = 41 link annotations.
        assert_eq!(text.matches("/Subtype /Link").count(), 41);
        assert!(text.contains("/Dest (section-19)"));
        assert!(text.contains("/Dest (contents)"));
        assert!(text.contains("/Dest (footnote:end)"));
    }
}

#[cfg(test)]
mod diagrams {
    use super::*;
    use crate::fonts::{DEFAULT_BODY_FONT, DEFAULT_MONO_FONT};
    use mdview_core::markdown::parse_editor;

    fn render(source: &str, font: &str) -> String {
        let doc = parse_editor(&format!("```mermaid\n{source}\n```"));
        let rendered = document(
            &doc,
            &Options {
                base: ".".into(),
                font: font.into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 20,
                paper: "a4",
            },
        );
        String::from_utf8(rendered.emitted_pictures[0].1.raw_bytes().to_vec()).unwrap()
    }

    #[test]
    fn state_labels_use_actual_font_metrics() {
        let source = "stateDiagram-v2\n    Pendiente --> Confirmado: confirmación recibida";
        let serif = render(source, DEFAULT_BODY_FONT);
        let mono = render(source, DEFAULT_MONO_FONT);
        let width = |s: &str| {
            s.split_once("viewBox=\"")
                .unwrap()
                .1
                .split_whitespace()
                .nth(2)
                .unwrap()
                .parse::<f64>()
                .unwrap()
        };
        assert!(
            width(&mono) > width(&serif),
            "{} vs {}",
            width(&mono),
            width(&serif)
        );
    }

    #[test]
    fn er_labels_use_the_print_fallback_for_an_unavailable_family() {
        let source = "erDiagram\n CLIENTE {\n string nombre\n string correo UK\n }";
        let page = render(source, "Missing Font 90412");
        assert!(page.contains(DEFAULT_BODY_FONT));
        assert!(!page.contains("Missing Font 90412"));
    }

    #[test]
    fn subgraph_heading_is_painted_above_edges() {
        let svg = render(
            "flowchart TB\n A --> B\n subgraph Plataforma[Plataforma de comercio]\n B --> C\n end",
            DEFAULT_BODY_FONT,
        );
        assert!(
            svg.find("class=\"cluster-label\"").unwrap() > svg.find("class=\"edgePaths\"").unwrap()
        );
    }

    #[test]
    fn non_latin_mermaid_labels_load_system_fonts_and_measure_width() {
        let source = "flowchart TD\n  A[مرحبا بالعالم] --> B[Hello]";
        let doc = parse_editor(&format!("```mermaid\n{source}\n```"));
        let rendered = document(
            &doc,
            &Options {
                base: ".".into(),
                font: DEFAULT_BODY_FONT.into(),
                mono: DEFAULT_MONO_FONT.into(),
                margin: 20,
                paper: "a4",
            },
        );
        assert!(rendered.catalog.system_fonts_loaded());
        assert_eq!(rendered.emitted_pictures.len(), 1);
        let PictureKind::Svg { tree, .. } = &rendered.emitted_pictures[0].1.kind else {
            panic!("expected SVG picture");
        };
        // Verify label measurement produced non-zero box width and usvg shaped glyphs.
        let mut shaped_arabic = false;
        fn walk(group: &usvg::Group, found: &mut bool) {
            for child in group.children() {
                match child {
                    usvg::Node::Group(g) => walk(g, found),
                    usvg::Node::Text(t) => {
                        for span in t.layouted() {
                            for g in &span.positioned_glyphs {
                                if g.text
                                    .chars()
                                    .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
                                {
                                    assert_ne!(g.id.0, 0, "Arabic glyph fell back to .notdef");
                                    *found = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        walk(tree.root(), &mut shaped_arabic);
        // Only assert glyph resolution when a system Arabic font is installed.
        let mut probe = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let arabic_face = probe.face_for_char(
            FontStyle {
                mono: false,
                bold: false,
                italic: false,
            },
            'م',
        );
        if probe.font(arabic_face).has_glyph('م') {
            assert!(shaped_arabic);
        }
        rendered.into_pdf().unwrap();
    }
}
