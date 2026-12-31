//! Fast batched `usvg::Tree` renderer for `krilla::Surface`.
//!
//! `krilla-svg` emits one `push_transform` + `draw_glyphs(&[1 glyph])` + `pop`
//! per character and clones the `fontdb::Database` on every SVG. This module
//! batches consecutive horizontal glyphs per span into a single `draw_glyphs`
//! call, reuses cached `KrillaFont` handles across all SVGs in a document, and
//! falls back to `krilla-svg` whenever a tree uses filters, masks, gradients,
//! patterns, blend modes, or embedded images.
use fontdb::{Database, ID, Source};
use krilla::{
    blend::BlendMode as KrillaBlendMode,
    color::{luma, rgb},
    geom::{PathBuilder, Point, Rect, Size, Transform},
    image::Image as KrillaImage,
    num::NormalizedF32,
    paint::{Fill, FillRule, LineCap, LineJoin, Paint, Stroke, StrokeDash},
    surface::Surface,
    text::{Font as KrillaFont, GlyphId, KrillaGlyph},
};
use krilla_svg::{SurfaceExt, SvgSettings};
use std::{collections::HashMap, sync::Arc};
use usvg::{Node, Opacity, PaintOrder, tiny_skia_path::PathSegment};

#[derive(Clone)]
pub struct RasterizedFilter {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    image: KrillaImage,
}

pub fn prerasterize_filters(
    tree: &usvg::Tree,
    display_scale: f32,
) -> Arc<Vec<Option<RasterizedFilter>>> {
    if !can_fast_render_group(tree.root()) {
        return Arc::new(Vec::new());
    }
    let mut out = Vec::new();
    collect_filters(tree.root(), display_scale, &mut out);
    Arc::new(out)
}

fn collect_filters(
    group: &usvg::Group,
    display_scale: f32,
    out: &mut Vec<Option<RasterizedFilter>>,
) {
    if !group.filters().is_empty() {
        out.push(rasterize_filter_group(group, display_scale));
        return;
    }
    for child in group.children() {
        if let Node::Group(g) = child {
            collect_filters(g, display_scale, out);
        }
    }
}

fn rasterize_filter_group(group: &usvg::Group, display_scale: f32) -> Option<RasterizedFilter> {
    let layer_bbox = group.layer_bounding_box().transform(group.transform())?;
    let max_dim = layer_bbox.width().max(layer_bbox.height());
    if max_dim <= 0.0 || !max_dim.is_finite() {
        return None;
    }
    // Scale relative to actual displayed PDF size (2x display points ≈ 144 DPI),
    // avoiding huge bitmaps for wide SVGs that are scaled down to fit the page.
    let raster_scale = (display_scale * 2.0).clamp(0.5, 2.0).min(2048.0 / max_dim);
    let width = (layer_bbox.width() * raster_scale).round().max(1.0) as u32;
    let height = (layer_bbox.height() * raster_scale).round().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;

    let initial_transform = usvg::Transform::from_scale(raster_scale, raster_scale)
        .pre_concat(usvg::Transform::from_translate(
            -layer_bbox.x(),
            -layer_bbox.y(),
        ))
        .pre_concat(usvg::Transform::from_translate(
            group.abs_layer_bounding_box().x(),
            group.abs_layer_bounding_box().y(),
        ));
    resvg::render_node(
        &Node::Group(Box::new(group.clone())),
        initial_transform,
        &mut pixmap.as_mut(),
    );

    // Demultiply RGBA pixels in place so we don't allocate a second full bitmap.
    for px in pixmap.data_mut().as_chunks_mut::<4>().0 {
        if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(px[0], px[1], px[2], px[3]) {
            let c = p.demultiply();
            px[0] = c.red();
            px[1] = c.green();
            px[2] = c.blue();
            px[3] = c.alpha();
        }
    }
    let image = KrillaImage::from_rgba8(pixmap.take(), width, height);
    Some(RasterizedFilter {
        x: layer_bbox.x(),
        y: layer_bbox.y(),
        width: layer_bbox.width(),
        height: layer_bbox.height(),
        image,
    })
}

#[derive(Default)]
pub struct SvgFontCache {
    fonts: HashMap<ID, Option<KrillaFont>>,
}

impl SvgFontCache {
    fn get(&mut self, db: &Database, id: ID) -> Option<KrillaFont> {
        if let Some(cached) = self.fonts.get(&id) {
            return cached.clone();
        }
        let face = db.face(id)?;
        let font = match &face.source {
            Source::Binary(data) | Source::SharedFile(_, data) => {
                KrillaFont::new(data.clone().into(), face.index)
            }
            Source::File(path) => {
                let bytes = std::fs::read(path).ok()?;
                KrillaFont::new(bytes.into(), face.index)
            }
        };
        self.fonts.insert(id, font.clone());
        font
    }
}

pub fn draw_svg(
    surface: &mut Surface<'_>,
    tree: &usvg::Tree,
    filters: &[Option<RasterizedFilter>],
    size: Size,
    font_cache: &mut SvgFontCache,
) {
    if !can_fast_render_group(tree.root()) {
        surface.draw_svg(
            tree,
            size,
            SvgSettings {
                embed_text: true,
                filter_scale: 2.0,
            },
        );
        return;
    }

    let old_fill = surface.get_fill().cloned();
    let old_stroke = surface.get_stroke().cloned();

    let tw = tree.size().width();
    let th = tree.size().height();
    let display_scale = size.width() / tw;
    let scale = Transform::from_scale(display_scale, size.height() / th);
    surface.push_transform(&scale);
    let clipped = if let Some(clip) = rect_to_path(Rect::from_xywh(0.0, 0.0, tw, th)) {
        surface.push_clip_path(&clip, &FillRule::NonZero);
        true
    } else {
        false
    };
    let mut filter_cursor = 0usize;
    render_group(
        tree.root(),
        tree.fontdb(),
        filters,
        &mut filter_cursor,
        display_scale,
        surface,
        font_cache,
    );
    if clipped {
        surface.pop();
    }
    surface.pop();

    surface.set_fill(old_fill);
    surface.set_stroke(old_stroke);
}

fn can_fast_render_paint(paint: &usvg::Paint) -> bool {
    matches!(paint, usvg::Paint::Color(_))
}

fn can_fast_render_clip(clip: &usvg::ClipPath) -> bool {
    if clip.clip_path().is_some() {
        return false;
    }
    can_fast_render_clip_group(clip.root())
}

fn can_fast_render_clip_group(group: &usvg::Group) -> bool {
    if !group.filters().is_empty() || group.mask().is_some() || group.clip_path().is_some() {
        return false;
    }
    for child in group.children() {
        match child {
            Node::Path(p) => {
                if p.fill()
                    .is_some_and(|f| f.rule() != usvg::FillRule::NonZero)
                {
                    return false;
                }
            }
            Node::Group(g) => {
                if !can_fast_render_clip_group(g) {
                    return false;
                }
            }
            Node::Text(_) | Node::Image(_) => return false,
        }
    }
    true
}

fn can_fast_render_group(group: &usvg::Group) -> bool {
    if !group.filters().is_empty() {
        return true;
    }
    if group.mask().is_some() || group.blend_mode() != usvg::BlendMode::Normal {
        return false;
    }
    if let Some(clip) = group.clip_path()
        && !can_fast_render_clip(clip)
    {
        return false;
    }
    for child in group.children() {
        match child {
            Node::Group(g) => {
                if !can_fast_render_group(g) {
                    return false;
                }
            }
            Node::Path(p) => {
                if p.fill().is_some_and(|f| !can_fast_render_paint(f.paint()))
                    || p.stroke()
                        .is_some_and(|s| !can_fast_render_paint(s.paint()))
                {
                    return false;
                }
            }
            Node::Text(t) => {
                for span in t.layouted() {
                    if span
                        .fill
                        .as_ref()
                        .is_some_and(|f| !can_fast_render_paint(f.paint()))
                        || span
                            .stroke
                            .as_ref()
                            .is_some_and(|s| !can_fast_render_paint(s.paint()))
                    {
                        return false;
                    }
                    for deco in [&span.overline, &span.underline, &span.line_through] {
                        if let Some(p) = deco
                            && (p.fill().is_some_and(|f| !can_fast_render_paint(f.paint()))
                                || p.stroke()
                                    .is_some_and(|s| !can_fast_render_paint(s.paint())))
                        {
                            return false;
                        }
                    }
                }
            }
            Node::Image(_) => return false,
        }
    }
    true
}

fn convert_blend_mode(mode: usvg::BlendMode) -> KrillaBlendMode {
    match mode {
        usvg::BlendMode::Normal => KrillaBlendMode::Normal,
        usvg::BlendMode::Multiply => KrillaBlendMode::Multiply,
        usvg::BlendMode::Screen => KrillaBlendMode::Screen,
        usvg::BlendMode::Overlay => KrillaBlendMode::Overlay,
        usvg::BlendMode::Darken => KrillaBlendMode::Darken,
        usvg::BlendMode::Lighten => KrillaBlendMode::Lighten,
        usvg::BlendMode::ColorDodge => KrillaBlendMode::ColorDodge,
        usvg::BlendMode::ColorBurn => KrillaBlendMode::ColorBurn,
        usvg::BlendMode::HardLight => KrillaBlendMode::HardLight,
        usvg::BlendMode::SoftLight => KrillaBlendMode::SoftLight,
        usvg::BlendMode::Difference => KrillaBlendMode::Difference,
        usvg::BlendMode::Exclusion => KrillaBlendMode::Exclusion,
        usvg::BlendMode::Hue => KrillaBlendMode::Hue,
        usvg::BlendMode::Saturation => KrillaBlendMode::Saturation,
        usvg::BlendMode::Color => KrillaBlendMode::Color,
        usvg::BlendMode::Luminosity => KrillaBlendMode::Luminosity,
    }
}

fn to_krilla_transform(t: usvg::Transform) -> Transform {
    Transform::from_row(t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)
}

fn rect_to_path(rect: Option<Rect>) -> Option<krilla::geom::Path> {
    let r = rect?;
    let mut pb = PathBuilder::new();
    pb.move_to(r.left(), r.top());
    pb.line_to(r.right(), r.top());
    pb.line_to(r.right(), r.bottom());
    pb.line_to(r.left(), r.bottom());
    pb.close();
    pb.finish()
}

fn convert_color(c: usvg::Color) -> Paint {
    if c.red == c.green && c.green == c.blue {
        luma::Color::new(c.red).into()
    } else {
        rgb::Color::new(c.red, c.green, c.blue).into()
    }
}

fn convert_fill(fill: &usvg::Fill) -> Option<Fill> {
    let usvg::Paint::Color(c) = fill.paint() else {
        return None;
    };
    Some(Fill {
        paint: convert_color(*c),
        opacity: NormalizedF32::new(fill.opacity().get()).unwrap_or(NormalizedF32::ONE),
        rule: match fill.rule() {
            usvg::FillRule::NonZero => FillRule::NonZero,
            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
        },
    })
}

fn convert_stroke(stroke: &usvg::Stroke) -> Option<Stroke> {
    let usvg::Paint::Color(c) = stroke.paint() else {
        return None;
    };
    let dash = stroke.dasharray().map(|arr| StrokeDash {
        offset: stroke.dashoffset(),
        array: arr.to_vec(),
    });
    Some(Stroke {
        paint: convert_color(*c),
        width: stroke.width().get(),
        miter_limit: stroke.miterlimit().get(),
        line_cap: match stroke.linecap() {
            usvg::LineCap::Butt => LineCap::Butt,
            usvg::LineCap::Round => LineCap::Round,
            usvg::LineCap::Square => LineCap::Square,
        },
        line_join: match stroke.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => LineJoin::Miter,
            usvg::LineJoin::Round => LineJoin::Round,
            usvg::LineJoin::Bevel => LineJoin::Bevel,
        },
        opacity: NormalizedF32::new(stroke.opacity().get()).unwrap_or(NormalizedF32::ONE),
        dash,
    })
}

fn convert_path(data: &usvg::tiny_skia_path::Path) -> Option<krilla::geom::Path> {
    let mut pb = PathBuilder::new();
    for seg in data.segments() {
        match seg {
            PathSegment::MoveTo(p) => pb.move_to(p.x, p.y),
            PathSegment::LineTo(p) => pb.line_to(p.x, p.y),
            PathSegment::QuadTo(p1, p2) => pb.quad_to(p1.x, p1.y, p2.x, p2.y),
            PathSegment::CubicTo(p1, p2, p3) => pb.cubic_to(p1.x, p1.y, p2.x, p2.y, p3.x, p3.y),
            PathSegment::Close => pb.close(),
        }
    }
    pb.finish()
}

fn extend_clip_segments(group: &usvg::Group, transform: &usvg::Transform, pb: &mut PathBuilder) {
    for child in group.children() {
        match child {
            Node::Path(p) if p.is_visible() => {
                for seg in p.data().segments() {
                    match seg {
                        PathSegment::MoveTo(mut pt) => {
                            transform.map_point(&mut pt);
                            pb.move_to(pt.x, pt.y);
                        }
                        PathSegment::LineTo(mut pt) => {
                            transform.map_point(&mut pt);
                            pb.line_to(pt.x, pt.y);
                        }
                        PathSegment::QuadTo(p1, p2) => {
                            let mut pts = [p1, p2];
                            transform.map_points(&mut pts);
                            pb.quad_to(pts[0].x, pts[0].y, pts[1].x, pts[1].y);
                        }
                        PathSegment::CubicTo(p1, p2, p3) => {
                            let mut pts = [p1, p2, p3];
                            transform.map_points(&mut pts);
                            pb.cubic_to(pts[0].x, pts[0].y, pts[1].x, pts[1].y, pts[2].x, pts[2].y);
                        }
                        PathSegment::Close => pb.close(),
                    }
                }
            }
            Node::Group(g) => {
                let next = transform.pre_concat(g.transform());
                extend_clip_segments(g, &next, pb);
            }
            _ => {}
        }
    }
}

fn render_group(
    group: &usvg::Group,
    db: &Database,
    filters: &[Option<RasterizedFilter>],
    filter_cursor: &mut usize,
    display_scale: f32,
    surface: &mut Surface<'_>,
    font_cache: &mut SvgFontCache,
) {
    if !group.filters().is_empty() {
        let rf = if *filter_cursor < filters.len() {
            let entry = filters[*filter_cursor].clone();
            *filter_cursor += 1;
            entry
        } else {
            rasterize_filter_group(group, display_scale)
        };
        if let Some(rf) = rf
            && let Some(size) = Size::from_wh(rf.width, rf.height)
        {
            let has_blend = group.blend_mode() != usvg::BlendMode::Normal;
            if has_blend {
                surface.push_blend_mode(convert_blend_mode(group.blend_mode()));
            }
            surface.push_transform(&Transform::from_translate(rf.x, rf.y));
            surface.draw_image(rf.image, size);
            surface.pop();
            if has_blend {
                surface.pop();
            }
        }
        return;
    }

    let mut pop_count = 0usize;
    let tf = group.transform();
    if !tf.is_identity() {
        surface.push_transform(&to_krilla_transform(tf));
        pop_count += 1;
    }

    if let Some(clip) = group.clip_path() {
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 0.0);
        let base = clip.transform();
        extend_clip_segments(clip.root(), &base, &mut pb);
        if let Some(path) = pb.finish() {
            surface.push_clip_path(&path, &FillRule::NonZero);
            pop_count += 1;
        }
    }

    if group.opacity() != Opacity::ONE {
        surface
            .push_opacity(NormalizedF32::new(group.opacity().get()).unwrap_or(NormalizedF32::ONE));
        pop_count += 1;
    }

    let should_isolate = group.isolate() || group.opacity() != Opacity::ONE;
    if should_isolate {
        surface.push_isolated();
        pop_count += 1;
    }

    for child in group.children() {
        match child {
            Node::Group(g) => render_group(
                g,
                db,
                filters,
                filter_cursor,
                display_scale,
                surface,
                font_cache,
            ),
            Node::Path(p) => render_path(p, surface),
            Node::Text(t) => render_text(t, db, surface, font_cache),
            Node::Image(_) => {}
        }
    }

    for _ in 0..pop_count {
        surface.pop();
    }
}

fn render_path(path: &usvg::Path, surface: &mut Surface<'_>) {
    if !path.is_visible() {
        return;
    }
    let fill = path.fill().and_then(convert_fill);
    let stroke = path.stroke().and_then(convert_stroke);
    if fill.is_none() && stroke.is_none() {
        return;
    }
    let Some(krilla_path) = convert_path(path.data()) else {
        return;
    };
    match path.paint_order() {
        PaintOrder::FillAndStroke => {
            surface.set_fill(fill);
            surface.set_stroke(stroke);
            surface.draw_path(&krilla_path);
        }
        PaintOrder::StrokeAndFill => {
            if stroke.is_some() {
                surface.set_fill(None);
                surface.set_stroke(stroke);
                surface.draw_path(&krilla_path);
            }
            if fill.is_some() {
                surface.set_fill(fill);
                surface.set_stroke(None);
                surface.draw_path(&krilla_path);
            }
        }
    }
}

fn render_text(
    text: &usvg::Text,
    db: &Database,
    surface: &mut Surface<'_>,
    font_cache: &mut SvgFontCache,
) {
    for span in text.layouted() {
        if !span.visible {
            continue;
        }
        if let Some(ref overline) = span.overline {
            render_path(overline, surface);
        }
        if let Some(ref underline) = span.underline {
            render_path(underline, surface);
        }

        let fill = span.fill.as_ref().and_then(convert_fill);
        let stroke = span.stroke.as_ref().and_then(convert_stroke);
        let font_size = span.font_size.get();
        let glyphs = &span.positioned_glyphs;
        let mut i = 0;

        while i < glyphs.len() {
            let g0 = &glyphs[i];
            let Some(font) = font_cache.get(db, g0.font) else {
                i += 1;
                continue;
            };
            let upem = font.units_per_em();
            let scale = font_size / upem;
            let tf0 = g0.transform();
            let is_axis_aligned = tf0.kx.abs() < 1e-6
                && tf0.ky.abs() < 1e-6
                && (tf0.sx - scale).abs() < scale * 1e-3 + 1e-6
                && (tf0.sy - scale).abs() < scale * 1e-3 + 1e-6;

            if is_axis_aligned {
                // Batch consecutive glyphs on the same baseline with the same font.
                let base_y = tf0.ty;
                let mut end = i + 1;
                while end < glyphs.len() {
                    let gn = &glyphs[end];
                    if gn.font != g0.font {
                        break;
                    }
                    let tfn = gn.transform();
                    if tfn.kx.abs() >= 1e-6
                        || tfn.ky.abs() >= 1e-6
                        || (tfn.sx - scale).abs() >= scale * 1e-3 + 1e-6
                        || (tfn.sy - scale).abs() >= scale * 1e-3 + 1e-6
                        || (tfn.ty - base_y).abs() >= 1e-2
                    {
                        break;
                    }
                    end += 1;
                }

                let start_x = tf0.tx;
                let mut run_text = String::new();
                let mut run_glyphs = Vec::with_capacity(end - i);
                for idx in i..end {
                    let g = &glyphs[idx];
                    let text_start = run_text.len();
                    run_text.push_str(&g.text);
                    let text_end = run_text.len();
                    let x_adv_em = if idx + 1 < end {
                        (glyphs[idx + 1].transform().tx - g.transform().tx) / font_size
                    } else {
                        0.0
                    };
                    run_glyphs.push(KrillaGlyph::new(
                        GlyphId::new(u32::from(g.id.0)),
                        x_adv_em,
                        0.0,
                        0.0,
                        0.0,
                        text_start..text_end,
                        None,
                    ));
                }

                draw_span_glyphs(
                    surface,
                    Point::from_xy(start_x, base_y),
                    &run_glyphs,
                    font,
                    &run_text,
                    font_size,
                    fill.clone(),
                    stroke.clone(),
                    span.paint_order,
                );
                i = end;
            } else {
                let transform = tf0.pre_concat(usvg::Transform::from_scale(
                    upem / font_size,
                    upem / font_size,
                ));
                surface.push_transform(&to_krilla_transform(transform));
                let single = [KrillaGlyph::new(
                    GlyphId::new(u32::from(g0.id.0)),
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0..g0.text.len(),
                    None,
                )];
                draw_span_glyphs(
                    surface,
                    Point::from_xy(0.0, 0.0),
                    &single,
                    font,
                    &g0.text,
                    font_size,
                    fill.clone(),
                    stroke.clone(),
                    span.paint_order,
                );
                surface.pop();
                i += 1;
            }
        }

        if let Some(ref line_through) = span.line_through {
            render_path(line_through, surface);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_span_glyphs(
    surface: &mut Surface<'_>,
    start: Point,
    glyphs: &[KrillaGlyph],
    font: KrillaFont,
    text: &str,
    font_size: f32,
    fill: Option<Fill>,
    stroke: Option<Stroke>,
    paint_order: PaintOrder,
) {
    if fill.is_none() && stroke.is_none() {
        surface.set_fill(Some(Fill {
            paint: rgb::Color::new(0, 0, 0).into(),
            opacity: NormalizedF32::ZERO,
            rule: FillRule::NonZero,
        }));
        surface.set_stroke(None);
        surface.draw_glyphs(start, glyphs, font, text, font_size, false);
    } else if matches!(paint_order, PaintOrder::FillAndStroke) || fill.is_none() || stroke.is_none()
    {
        surface.set_fill(fill);
        surface.set_stroke(stroke);
        surface.draw_glyphs(start, glyphs, font, text, font_size, false);
    } else {
        surface.set_fill(None);
        surface.set_stroke(stroke);
        surface.draw_glyphs(start, glyphs, font.clone(), text, font_size, true);
        surface.set_fill(fill);
        surface.set_stroke(None);
        surface.draw_glyphs(start, glyphs, font, text, font_size, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::{DEFAULT_BODY_FONT, DEFAULT_MONO_FONT, FontCatalog};
    use krilla::{Document, SerializeSettings, page::PageSettings};

    #[test]
    fn batched_svg_text_and_prerasterized_filters_render_cleanly() {
        let mut catalog = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let db = catalog.svg_fontdb_for_mermaid();
        let opts = usvg::Options {
            font_family: DEFAULT_BODY_FONT.to_owned(),
            fontdb: db,
            ..Default::default()
        };

        // Fast-path SVG with multi-character text and a drop-shadow filter.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="80">
            <defs><filter id="shadow"><feDropShadow dx="2" dy="2" stdDeviation="2"/></filter></defs>
            <g filter="url(#shadow)"><rect x="10" y="10" width="80" height="30" fill="#eef"/></g>
            <text x="15" y="60" font-size="14" fill="#111">Hello world</text>
        </svg>"##;
        let tree = usvg::Tree::from_str(svg, &opts).unwrap();
        assert!(can_fast_render_group(tree.root()));
        let filters = prerasterize_filters(&tree, 1.0);
        assert_eq!(filters.len(), 1);
        assert!(filters[0].is_some());

        let mut doc = Document::new_with(SerializeSettings {
            compress_content_streams: false,
            ..Default::default()
        });
        let mut page = doc.start_page_with(PageSettings::from_wh(300.0, 200.0).unwrap());
        let mut surface = page.surface();
        let mut cache = SvgFontCache::default();
        draw_svg(
            &mut surface,
            &tree,
            &filters,
            Size::from_wh(240.0, 80.0).unwrap(),
            &mut cache,
        );
        surface.finish();
        page.finish();
        let pdf = doc.finish().unwrap();
        let content = String::from_utf8_lossy(&pdf);
        // "Hello world" (11 chars) should be batched into a single BT..ET block, not 11.
        assert_eq!(content.matches("\nBT\n").count(), 1);
        assert!(content.contains("/Subtype /Image"));

        // Gradient SVG falls back cleanly to krilla-svg.
        let grad_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60">
            <defs><linearGradient id="g"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs>
            <rect width="60" height="60" fill="url(#g)"/>
        </svg>"##;
        let grad_tree = usvg::Tree::from_str(grad_svg, &opts).unwrap();
        assert!(!can_fast_render_group(grad_tree.root()));
        assert!(prerasterize_filters(&grad_tree, 1.0).is_empty());
        let mut doc2 = Document::new();
        let mut page2 = doc2.start_page_with(PageSettings::from_wh(100.0, 100.0).unwrap());
        let mut surface2 = page2.surface();
        draw_svg(
            &mut surface2,
            &grad_tree,
            &[],
            Size::from_wh(60.0, 60.0).unwrap(),
            &mut cache,
        );
        surface2.finish();
        page2.finish();
        assert!(doc2.finish().unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn filtered_group_with_blend_mode_applies_pdf_blend_mode() {
        let mut catalog = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let opts = usvg::Options {
            font_family: DEFAULT_BODY_FONT.to_owned(),
            fontdb: catalog.svg_fontdb_for_mermaid(),
            ..Default::default()
        };
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
            <defs><filter id="s"><feDropShadow dx="2" dy="2" stdDeviation="1"/></filter></defs>
            <rect width="200" height="100" fill="#ffff00"/>
            <g filter="url(#s)" style="mix-blend-mode: multiply">
                <rect x="30" y="20" width="140" height="60" fill="#00ffff"/>
            </g>
        </svg>"##;
        let tree = usvg::Tree::from_str(svg, &opts).unwrap();
        let filters = prerasterize_filters(&tree, 1.0);
        assert_eq!(filters.len(), 1);

        let mut doc = Document::new_with(SerializeSettings {
            compress_content_streams: false,
            ..Default::default()
        });
        let mut page = doc.start_page_with(PageSettings::from_wh(200.0, 100.0).unwrap());
        let mut surface = page.surface();
        let mut cache = SvgFontCache::default();
        draw_svg(
            &mut surface,
            &tree,
            &filters,
            Size::from_wh(200.0, 100.0).unwrap(),
            &mut cache,
        );
        surface.finish();
        page.finish();
        let pdf = doc.finish().unwrap();
        let content = String::from_utf8_lossy(&pdf);
        assert!(
            content.contains("/BM /Multiply"),
            "expected Multiply blend mode on filtered group"
        );
    }
}
