//! Local image loading, streaming PNG decoding/downscaling, SVG parsing,
//! size capping and security path checks.
use crate::svg_render::{self, RasterizedFilter};
use krilla::image::{BitsPerComponent, CustomImage, Image as KrillaImage, ImageColorspace};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_RASTER_W: u32 = 1200;
const MAX_RASTER_H: u32 = 1600;
const MAX_POOLED_BUFFERS: usize = 2;
const MAX_POOLED_CAPACITY: usize = 6 * 1024 * 1024;

static PIXEL_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn take_pixel_buf(len: usize) -> Vec<u8> {
    if let Ok(mut pool) = PIXEL_POOL.lock()
        && let Some(mut buf) = pool.pop()
    {
        buf.clear();
        if buf.capacity() < len {
            buf.reserve(len);
        }
        return buf;
    }
    Vec::with_capacity(len)
}

fn return_pixel_buf(mut buf: Vec<u8>) {
    if buf.capacity() == 0 || buf.capacity() > MAX_POOLED_CAPACITY {
        return;
    }
    buf.clear();
    if let Ok(mut pool) = PIXEL_POOL.lock()
        && pool.len() < MAX_POOLED_BUFFERS
    {
        pool.push(buf);
    }
}

/// Drops cached scratch pixel buffers before final PDF serialization.
pub fn clear_scratch_pool() {
    if let Ok(mut pool) = PIXEL_POOL.lock() {
        pool.clear();
    }
}

#[derive(Clone)]
pub enum PictureKind {
    Svg {
        tree: Arc<usvg::Tree>,
        filters: Arc<Vec<Option<RasterizedFilter>>>,
        #[cfg(test)]
        raw: Arc<Vec<u8>>,
    },
    Raster {
        image: KrillaImage,
        #[cfg(test)]
        raw: Arc<Vec<u8>>,
    },
}

#[derive(Clone)]
pub struct Picture {
    pub kind: PictureKind,
    pub width: f64,
    pub height: f64,
}

impl Picture {
    #[cfg(test)]
    pub fn raw_bytes(&self) -> &[u8] {
        match &self.kind {
            PictureKind::Svg { raw, .. } => raw,
            PictureKind::Raster { raw, .. } => raw,
        }
    }
}

#[derive(Clone)]
struct RawRaster {
    color: Arc<Vec<u8>>,
    alpha: Option<Arc<Vec<u8>>>,
    width: u32,
    height: u32,
    color_space: ImageColorspace,
    content_hash: u64,
}

impl Hash for RawRaster {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.width.hash(state);
        self.height.hash(state);
        self.color_space.hash(state);
        self.alpha.is_some().hash(state);
        self.content_hash.hash(state);
    }
}

impl CustomImage for RawRaster {
    fn color_channel(&self) -> &[u8] {
        &self.color
    }

    fn alpha_channel(&self) -> Option<&[u8]> {
        self.alpha.as_deref().map(Vec::as_slice)
    }

    fn bits_per_component(&self) -> BitsPerComponent {
        BitsPerComponent::Eight
    }

    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn icc_profile(&self) -> Option<&[u8]> {
        None
    }

    fn color_space(&self) -> ImageColorspace {
        self.color_space
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

fn svg_has_text(bytes: &[u8]) -> bool {
    bytes.windows(5).any(|w| w == b"<text" || w == b":text")
}

pub fn svg_with_options(
    bytes: Vec<u8>,
    font_family: Option<&str>,
    fontdb: Option<Arc<fontdb::Database>>,
) -> Option<Picture> {
    let has_text = svg_has_text(&bytes);
    let opts = if let Some(db) = fontdb.filter(|_| has_text || font_family.is_some()) {
        usvg::Options {
            font_family: font_family.unwrap_or_default().to_owned(),
            fontdb: db,
            ..Default::default()
        }
    } else {
        usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(&bytes, &opts).ok()?;
    let size = tree.size();
    let width = f64::from(size.width());
    let height = f64::from(size.height());
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let max_display_w = 450.0f64.min(width * 0.75);
    let display_scale = (max_display_w / width) as f32;
    let filters = svg_render::prerasterize_filters(&tree, display_scale);
    Some(Picture {
        kind: PictureKind::Svg {
            tree: Arc::new(tree),
            filters,
            #[cfg(test)]
            raw: Arc::new(bytes),
        },
        width,
        height,
    })
}

fn has_authority_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once("://") else {
        return false;
    };
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

pub fn local_path(base: &Path, url: &str) -> Option<PathBuf> {
    if has_authority_scheme(url)
        || (url.len() >= 5 && url.as_bytes()[..5].eq_ignore_ascii_case(b"data:"))
    {
        return None;
    }
    let name = url.split(['?', '#']).next()?;
    let decoded = percent_encoding::percent_decode_str(name)
        .decode_utf8()
        .ok()?;
    if decoded.starts_with("//") || decoded.starts_with(r"\\") {
        return None;
    }
    Some(base.join(decoded.as_ref()))
}

pub fn local_svg_needs_system_fonts(base: &Path, url: &str) -> bool {
    local_path(base, url).is_some_and(|path| {
        path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            && std::fs::read(&path).is_ok_and(|bytes| svg_has_text(&bytes))
    })
}

/// Validates JPEG framing (SOI, marker segments up to SOS, and trailing EOI)
/// without allocating a decoded pixel buffer.
fn jpeg_framing_valid(data: &[u8]) -> bool {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return false;
    }
    let mut i = 2;
    while i + 1 < data.len() {
        while i < data.len() && data[i] != 0xFF {
            i += 1;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            return false;
        }
        let marker = data[i];
        i += 1;
        match marker {
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            0xD9 => return false,
            0xDA => {
                if i + 2 > data.len() {
                    return false;
                }
                let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                if seg_len < 2 || i + seg_len > data.len() {
                    return false;
                }
                i += seg_len;
                // Entropy-coded scan data follows; verify an EOI marker exists.
                return data[i..].windows(2).any(|w| w == [0xFF, 0xD9]);
            }
            _ => {
                if i + 2 > data.len() {
                    return false;
                }
                let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
                if seg_len < 2 || i + seg_len > data.len() {
                    return false;
                }
                i += seg_len;
            }
        }
    }
    false
}

fn thumbnail_dimensions(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let ratio = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h));
    let nw = ((f64::from(w) * ratio).round() as u32).max(1);
    let nh = ((f64::from(h) * ratio).round() as u32).max(1);
    (nw, nh)
}

fn finish_custom_raster(
    color: Vec<u8>,
    alpha: Option<Vec<u8>>,
    width: u32,
    height: u32,
    color_space: ImageColorspace,
    content_hash: u64,
    #[cfg_attr(not(test), allow(unused_variables))] original: Option<Arc<Vec<u8>>>,
) -> Option<Picture> {
    #[cfg(test)]
    let raw = match original {
        Some(bytes) => bytes,
        None => encode_test_png(&color, alpha.as_deref(), width, height, color_space)?,
    };

    let color_arc = Arc::new(color);
    let alpha_arc = alpha.map(Arc::new);
    let raster = RawRaster {
        color: color_arc.clone(),
        alpha: alpha_arc.clone(),
        width,
        height,
        color_space,
        content_hash,
    };
    let image = KrillaImage::from_custom(raster, true).ok()?;

    // Krilla eagerly deflates and drops `RawRaster` inside `from_custom`
    // (krilla's `rayon` feature is disabled), so reclaim the pixel buffers.
    if let Ok(buf) = Arc::try_unwrap(color_arc) {
        return_pixel_buf(buf);
    }
    if let Some(a_arc) = alpha_arc
        && let Ok(buf) = Arc::try_unwrap(a_arc)
    {
        return_pixel_buf(buf);
    }

    Some(Picture {
        kind: PictureKind::Raster {
            image,
            #[cfg(test)]
            raw,
        },
        width: f64::from(width),
        height: f64::from(height),
    })
}

#[cfg(test)]
fn encode_test_png(
    color: &[u8],
    alpha: Option<&[u8]>,
    width: u32,
    height: u32,
    color_space: ImageColorspace,
) -> Option<Arc<Vec<u8>>> {
    let mut out = Cursor::new(Vec::new());
    let img = match (color_space, alpha) {
        (ImageColorspace::Luma, None) => image::DynamicImage::ImageLuma8(
            image::GrayImage::from_raw(width, height, color.to_vec())?,
        ),
        (ImageColorspace::Luma, Some(a)) => {
            let mut la = Vec::with_capacity(color.len() * 2);
            for (&g, &al) in color.iter().zip(a.iter()) {
                la.push(g);
                la.push(al);
            }
            image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_raw(width, height, la)?)
        }
        (ImageColorspace::Rgb, None) => image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(
            width,
            height,
            color.to_vec(),
        )?),
        (ImageColorspace::Rgb, Some(a)) => {
            let mut rgba = Vec::with_capacity(a.len() * 4);
            for (rgb, &al) in color.as_chunks::<3>().0.iter().zip(a.iter()) {
                rgba.extend_from_slice(rgb);
                rgba.push(al);
            }
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(width, height, rgba)?)
        }
        _ => return None,
    };
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Arc::new(out.into_inner()))
}

enum PngStreamResult {
    Done(Option<Picture>),
    Fallback,
}

/// Streams a non-interlaced PNG one scanline at a time directly into the
/// target (optionally box-downscaled) RGB/Luma + lazy Alpha buffers so large
/// PNGs never allocate a full-resolution decoded frame.
fn try_stream_png(raw: Vec<u8>) -> PngStreamResult {
    let content_hash = hash_bytes(&raw);
    let mut decoder = png::Decoder::new(Cursor::new(raw.as_slice()));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let Ok(mut reader) = decoder.read_info() else {
        return PngStreamResult::Done(None);
    };
    let info = reader.info();
    let src_w = info.width;
    let src_h = info.height;
    if src_w == 0 || src_h == 0 {
        return PngStreamResult::Done(None);
    }
    if info.interlaced {
        return PngStreamResult::Fallback;
    }
    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != png::BitDepth::Eight {
        return PngStreamResult::Fallback;
    }
    let (src_ch, color_space, has_alpha_ch) = match color_type {
        png::ColorType::Grayscale => (1usize, ImageColorspace::Luma, false),
        png::ColorType::GrayscaleAlpha => (2usize, ImageColorspace::Luma, true),
        png::ColorType::Rgb => (3usize, ImageColorspace::Rgb, false),
        png::ColorType::Rgba => (4usize, ImageColorspace::Rgb, true),
        _ => return PngStreamResult::Fallback,
    };
    let dst_ch = if matches!(color_space, ImageColorspace::Luma) {
        1usize
    } else {
        3usize
    };

    let needs_resize = src_w > MAX_RASTER_W || src_h > MAX_RASTER_H;
    let (dst_w, dst_h) = if needs_resize {
        thumbnail_dimensions(src_w, src_h, MAX_RASTER_W, MAX_RASTER_H)
    } else {
        (src_w, src_h)
    };
    let dst_pixels = (dst_w as usize).saturating_mul(dst_h as usize);
    let mut color = take_pixel_buf(dst_pixels * dst_ch);
    let mut alpha: Option<Vec<u8>> = None;

    if !needs_resize {
        let expected_len = dst_pixels * dst_ch;
        if !has_alpha_ch && reader.output_buffer_size() == Some(expected_len) {
            color.resize(expected_len, 0);
            if reader.next_frame(&mut color).is_err() {
                return_pixel_buf(color);
                return PngStreamResult::Done(None);
            }
        } else {
            let mut emitted_pixels = 0usize;
            for _ in 0..src_h {
                let row = match reader.next_row() {
                    Ok(Some(row)) => row,
                    _ => {
                        return_pixel_buf(color);
                        if let Some(a) = alpha {
                            return_pixel_buf(a);
                        }
                        return PngStreamResult::Done(None);
                    }
                };
                let data = row.data();
                if data.len() < (src_w as usize) * src_ch {
                    return_pixel_buf(color);
                    if let Some(a) = alpha {
                        return_pixel_buf(a);
                    }
                    return PngStreamResult::Done(None);
                }
                if !has_alpha_ch {
                    color.extend_from_slice(&data[..(src_w as usize) * dst_ch]);
                    emitted_pixels += src_w as usize;
                } else if src_ch == 4 {
                    for px in data[..(src_w as usize) * 4].as_chunks::<4>().0 {
                        color.extend_from_slice(&px[..3]);
                        let a = px[3];
                        if let Some(ref mut alpha_buf) = alpha {
                            alpha_buf.push(a);
                        } else if a != 255 {
                            let mut alpha_buf = take_pixel_buf(dst_pixels);
                            alpha_buf.resize(emitted_pixels, 255);
                            alpha_buf.push(a);
                            alpha = Some(alpha_buf);
                        }
                        emitted_pixels += 1;
                    }
                } else {
                    // GrayscaleAlpha (2 bytes/px)
                    for px in data[..(src_w as usize) * 2].as_chunks::<2>().0 {
                        color.push(px[0]);
                        let a = px[1];
                        if let Some(ref mut alpha_buf) = alpha {
                            alpha_buf.push(a);
                        } else if a != 255 {
                            let mut alpha_buf = take_pixel_buf(dst_pixels);
                            alpha_buf.resize(emitted_pixels, 255);
                            alpha_buf.push(a);
                            alpha = Some(alpha_buf);
                        }
                        emitted_pixels += 1;
                    }
                }
            }
        }
    } else {
        // Streaming box-filter downscale: keep only one destination row accumulator
        // (~14 KiB) in memory instead of decoding the entire full-resolution image.
        let dst_w_usize = dst_w as usize;
        let src_w_usize = src_w as usize;
        let mut x_map: Vec<u16> = Vec::with_capacity(src_w_usize);
        for sx in 0..src_w_usize {
            let dx = ((sx as u64) * (dst_w as u64) / (src_w as u64)) as u16;
            x_map.push(dx.min((dst_w - 1) as u16));
        }
        let mut accum = vec![0u32; dst_w_usize * src_ch];
        let mut counts = vec![0u32; dst_w_usize];
        let mut cur_dy: u32 = 0;
        let mut emitted_pixels = 0usize;

        let flush_row = |accum: &mut [u32],
                         counts: &mut [u32],
                         color: &mut Vec<u8>,
                         alpha: &mut Option<Vec<u8>>,
                         emitted_pixels: &mut usize| {
            for (dx, &raw_cnt) in counts.iter().enumerate() {
                let cnt = raw_cnt.max(1);
                let half = cnt / 2;
                let base = dx * src_ch;
                for c in 0..dst_ch {
                    color.push(((accum[base + c] + half) / cnt) as u8);
                }
                if has_alpha_ch {
                    let a = ((accum[base + dst_ch] + half) / cnt) as u8;
                    if let Some(alpha_buf) = alpha.as_mut() {
                        alpha_buf.push(a);
                    } else if a != 255 {
                        let mut alpha_buf = take_pixel_buf(dst_pixels);
                        alpha_buf.resize(*emitted_pixels, 255);
                        alpha_buf.push(a);
                        *alpha = Some(alpha_buf);
                    }
                }
                *emitted_pixels += 1;
            }
            accum.fill(0);
            counts.fill(0);
        };

        for sy in 0..src_h {
            let row = match reader.next_row() {
                Ok(Some(row)) => row,
                _ => {
                    return_pixel_buf(color);
                    if let Some(a) = alpha {
                        return_pixel_buf(a);
                    }
                    return PngStreamResult::Done(None);
                }
            };
            let dy = (((sy as u64) * (dst_h as u64)) / (src_h as u64)) as u32;
            let dy = dy.min(dst_h - 1);
            if dy != cur_dy {
                flush_row(
                    &mut accum,
                    &mut counts,
                    &mut color,
                    &mut alpha,
                    &mut emitted_pixels,
                );
                cur_dy = dy;
            }
            let data = row.data();
            if data.len() < src_w_usize * src_ch {
                return_pixel_buf(color);
                if let Some(a) = alpha {
                    return_pixel_buf(a);
                }
                return PngStreamResult::Done(None);
            }
            let row_bytes = &data[..src_w_usize * src_ch];
            match src_ch {
                3 => {
                    for (px, &dx) in row_bytes.as_chunks::<3>().0.iter().zip(&x_map) {
                        let d = dx as usize;
                        let dbase = d * 3;
                        accum[dbase] += u32::from(px[0]);
                        accum[dbase + 1] += u32::from(px[1]);
                        accum[dbase + 2] += u32::from(px[2]);
                        counts[d] += 1;
                    }
                }
                4 => {
                    for (px, &dx) in row_bytes.as_chunks::<4>().0.iter().zip(&x_map) {
                        let d = dx as usize;
                        let dbase = d * 4;
                        accum[dbase] += u32::from(px[0]);
                        accum[dbase + 1] += u32::from(px[1]);
                        accum[dbase + 2] += u32::from(px[2]);
                        accum[dbase + 3] += u32::from(px[3]);
                        counts[d] += 1;
                    }
                }
                1 => {
                    for (&v, &dx) in row_bytes.iter().zip(&x_map) {
                        let d = dx as usize;
                        accum[d] += u32::from(v);
                        counts[d] += 1;
                    }
                }
                _ => {
                    for (px, &dx) in row_bytes.as_chunks::<2>().0.iter().zip(&x_map) {
                        let d = dx as usize;
                        let dbase = d * 2;
                        accum[dbase] += u32::from(px[0]);
                        accum[dbase + 1] += u32::from(px[1]);
                        counts[d] += 1;
                    }
                }
            }
        }
        flush_row(
            &mut accum,
            &mut counts,
            &mut color,
            &mut alpha,
            &mut emitted_pixels,
        );
    }

    drop(reader);
    #[cfg(test)]
    let original = (!needs_resize).then(|| Arc::new(raw));
    #[cfg(not(test))]
    let original = None;
    #[cfg(not(test))]
    drop(raw);

    PngStreamResult::Done(finish_custom_raster(
        color,
        alpha,
        dst_w,
        dst_h,
        color_space,
        content_hash,
        original,
    ))
}

#[cfg(test)]
pub fn local(base: &Path, url: &str) -> Option<Picture> {
    local_with_svg_opts(base, url, None, None)
}

pub fn local_with_svg_opts(
    base: &Path,
    url: &str,
    font_family: Option<&str>,
    fontdb: Option<Arc<fontdb::Database>>,
) -> Option<Picture> {
    let path = local_path(base, url)?;
    if !path.is_file() {
        return None;
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return svg_with_options(std::fs::read(path).ok()?, font_family, fontdb);
    }
    let mut raw = std::fs::read(&path).ok()?;
    if matches!(raw.get(4..12), Some(b"ftypmif1" | b"ftypavis")) {
        let end = u32::from_be_bytes(raw[..4].try_into().ok()?) as usize;
        let (brands, _) = raw.get(16..end)?.as_chunks::<4>();
        if brands.contains(b"avif") {
            raw[8..12].copy_from_slice(b"avif");
        }
    }
    if raw.get(4..12) == Some(b"ftypavif") {
        let content_hash = hash_bytes(&raw);
        let img = decode_avif(&raw)?;
        drop(raw);
        return from_dynamic_image(img, content_hash, None);
    }
    if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        match try_stream_png(raw) {
            PngStreamResult::Done(pic) => return pic,
            PngStreamResult::Fallback => {
                // Re-read only for rare interlaced / exotic PNGs.
                raw = std::fs::read(&path).ok()?;
            }
        }
    }
    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    if w <= MAX_RASTER_W && h <= MAX_RASTER_H && format == image::ImageFormat::Jpeg {
        if !jpeg_framing_valid(&raw) {
            return None;
        }
        let shared = Arc::new(raw);
        let image = KrillaImage::from_jpeg(shared.clone().into(), true).ok()?;
        return Some(Picture {
            kind: PictureKind::Raster {
                image,
                #[cfg(test)]
                raw: shared,
            },
            width: f64::from(w),
            height: f64::from(h),
        });
    }
    let content_hash = hash_bytes(&raw);
    let decoded = image::load_from_memory(&raw).ok()?;
    #[cfg(test)]
    let original = (w <= MAX_RASTER_W
        && h <= MAX_RASTER_H
        && matches!(
            format,
            image::ImageFormat::Png | image::ImageFormat::Gif | image::ImageFormat::WebP
        ))
    .then(|| Arc::new(raw));
    #[cfg(not(test))]
    let original = None;
    #[cfg(not(test))]
    drop(raw);
    from_dynamic_image(decoded, content_hash, original)
}

fn from_dynamic_image(
    img: image::DynamicImage,
    content_hash: u64,
    original: Option<Arc<Vec<u8>>>,
) -> Option<Picture> {
    let img = if img.width() > MAX_RASTER_W || img.height() > MAX_RASTER_H {
        img.thumbnail(MAX_RASTER_W, MAX_RASTER_H)
    } else {
        img
    };
    let width = img.width();
    let height = img.height();
    if width == 0 || height == 0 {
        return None;
    }
    let (color, alpha, color_space) = match img {
        image::DynamicImage::ImageLuma8(gray) => (gray.into_raw(), None, ImageColorspace::Luma),
        image::DynamicImage::ImageRgb8(rgb) => (rgb.into_raw(), None, ImageColorspace::Rgb),
        other => {
            // Compact RGBA -> RGB in place and only allocate alpha if transparent.
            let mut rgba = other.into_rgba8().into_raw();
            let pixels = (width as usize) * (height as usize);
            let mut alpha: Option<Vec<u8>> = None;
            for i in 0..pixels {
                let s = i * 4;
                let d = i * 3;
                let r = rgba[s];
                let g = rgba[s + 1];
                let b = rgba[s + 2];
                let a = rgba[s + 3];
                rgba[d] = r;
                rgba[d + 1] = g;
                rgba[d + 2] = b;
                if let Some(ref mut alpha_buf) = alpha {
                    alpha_buf.push(a);
                } else if a != 255 {
                    let mut alpha_buf = take_pixel_buf(pixels);
                    alpha_buf.resize(i, 255);
                    alpha_buf.push(a);
                    alpha = Some(alpha_buf);
                }
            }
            rgba.truncate(pixels * 3);
            (rgba, alpha, ImageColorspace::Rgb)
        }
    };
    finish_custom_raster(
        color,
        alpha,
        width,
        height,
        color_space,
        content_hash,
        original,
    )
}

// Match the editor's AVIF still conversion without depending on GPUI.
fn decode_avif(bytes: &[u8]) -> Option<image::DynamicImage> {
    use avif_decode::{Decoder, Image};
    use image::{ImageBuffer, Rgba};
    let decoded = Decoder::from_avif(bytes).and_then(Decoder::to_image).ok()?;
    macro_rules! convert {
        ($img:expr, $p:ident, $channels:expr) => {
            ImageBuffer::from_fn($img.width() as u32, $img.height() as u32, |x, y| {
                let $p = $img[(x as usize, y as usize)];
                Rgba($channels)
            })
        };
    }
    let high = |n: u16| (n >> 8) as u8;
    Some(image::DynamicImage::ImageRgba8(match decoded {
        Image::Rgb8(i) => convert!(i, p, [p.r, p.g, p.b, 255]),
        Image::Rgba8(i) => convert!(i, p, [p.r, p.g, p.b, p.a]),
        Image::Gray8(i) => convert!(i, p, [p.value(), p.value(), p.value(), 255]),
        Image::Rgb16(i) => convert!(i, p, [high(p.r), high(p.g), high(p.b), 255]),
        Image::Rgba16(i) => convert!(i, p, [high(p.r), high(p.g), high(p.b), high(p.a)]),
        Image::Gray16(i) => convert!(
            i,
            p,
            [high(p.value()), high(p.value()), high(p.value()), 255]
        ),
    }))
}

/// Computes the display width (in PDF points) retaining the preview's
/// 600 × 800 CSS pixel limit and shrinking further for large margins or
/// narrow containers.
pub fn display_width_pt(img: &Picture, paper: &str, margin_mm: u8, avail_width_pt: f64) -> f64 {
    let (w, h) = if paper == "a4" {
        (210., 297.)
    } else {
        (215.9, 279.4)
    };
    let room = |mm: f64| (mm - 2. * f64::from(margin_mm)) * 72. / 25.4;
    (img.width * 0.75)
        .min(450.)
        .min(room(w))
        .min(avail_width_pt)
        .min(room(h).min(600.) * img.width / img.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_image_paths_match_preview_scheme_rules() {
        let base = Path::new("/docs");
        assert_eq!(
            local_path(base, "dir/foo://bar.png"),
            Some(base.join("dir/foo://bar.png"))
        );
        assert_eq!(
            local_path(base, "https%3A//bar.png"),
            Some(base.join("https://bar.png"))
        );
        assert_eq!(
            local_path(base, "img.png?ref=https://example.com#frag"),
            Some(base.join("img.png"))
        );
        for rejected in [
            "https://example.com/a.png",
            "http://example.com/a.png",
            "file:///etc/passwd",
            "data:image/png;base64,AA==",
            "DATA:image/svg+xml,<svg/>",
            "//cdn.example.com/a.png",
            "%2F%2Fserver/share/a.png",
            r"\\server\share\a.png",
        ] {
            assert_eq!(local_path(base, rejected), None, "{rejected}");
        }
    }

    #[test]
    fn local_svg_system_font_check_skips_text_free_svgs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("shape.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("label.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><text x="1" y="8">Hi</text></svg>"#,
        )
        .unwrap();
        assert!(!local_svg_needs_system_fonts(dir.path(), "shape.svg"));
        assert!(local_svg_needs_system_fonts(dir.path(), "label.svg"));
        assert!(!local_svg_needs_system_fonts(dir.path(), "missing.svg"));
    }

    #[test]
    fn streaming_png_handles_rgba_downscale_and_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        // Oversized RGBA PNG with transparency
        let mut rgba = image::RgbaImage::new(1500, 100);
        for (x, y, px) in rgba.enumerate_pixels_mut() {
            *px = image::Rgba([200, 50, 10, if (x + y) % 2 == 0 { 128 } else { 255 }]);
        }
        let path = dir.path().join("wide.png");
        rgba.save(&path).unwrap();
        let pic = local(dir.path(), "wide.png").expect("wide rgba png loads");
        assert_eq!((pic.width as u32, pic.height as u32), (1200, 80));

        // Oversized grayscale PNG
        let gray = image::GrayImage::from_pixel(1500, 100, image::Luma([180]));
        let gpath = dir.path().join("gray.png");
        gray.save(&gpath).unwrap();
        let gpic = local(dir.path(), "gray.png").expect("wide gray png loads");
        assert_eq!((gpic.width as u32, gpic.height as u32), (1200, 80));

        // Small opaque RGBA PNG and GrayscaleAlpha PNG
        let small_rgba = image::RgbaImage::from_pixel(32, 24, image::Rgba([10, 20, 30, 255]));
        small_rgba.save(dir.path().join("opaque_rgba.png")).unwrap();
        let sp = local(dir.path(), "opaque_rgba.png").expect("small rgba loads");
        assert_eq!((sp.width as u32, sp.height as u32), (32, 24));

        // Truncated PNG falls back cleanly
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(dir.path().join("trunc.png"), &bytes[..bytes.len() / 2]).unwrap();
        assert!(local(dir.path(), "trunc.png").is_none());

        // Truncated JPEG after header (missing EOI) falls back cleanly
        let jpg_path = dir.path().join("ok.jpg");
        image::RgbImage::from_pixel(64, 64, image::Rgb([100, 120, 140]))
            .save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .unwrap();
        let jpg_bytes = std::fs::read(&jpg_path).unwrap();
        assert!(local(dir.path(), "ok.jpg").is_some());
        std::fs::write(
            dir.path().join("trunc.jpg"),
            &jpg_bytes[..jpg_bytes.len() - 4],
        )
        .unwrap();
        assert!(local(dir.path(), "trunc.jpg").is_none());
    }
}
