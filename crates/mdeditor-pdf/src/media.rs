//! Local image loading, SVG parsing, size capping and security path checks.
use crate::svg_render::{self, RasterizedFilter};
use krilla::image::{BitsPerComponent, CustomImage, Image as KrillaImage, ImageColorspace};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub enum PictureKind {
    Svg {
        tree: Arc<usvg::Tree>,
        filters: Arc<Vec<Option<RasterizedFilter>>>,
        #[cfg(test)]
        raw: Vec<u8>,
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

#[derive(Clone, Hash)]
struct RawRaster {
    color: Arc<Vec<u8>>,
    alpha: Option<Arc<Vec<u8>>>,
    width: u32,
    height: u32,
    color_space: ImageColorspace,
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

pub fn svg_with_options(
    bytes: Vec<u8>,
    font_family: Option<&str>,
    fontdb: Option<Arc<fontdb::Database>>,
) -> Option<Picture> {
    let has_text = bytes.windows(5).any(|w| w == b"<text");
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
            raw: bytes,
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
            && std::fs::read(&path).is_ok_and(|bytes| bytes.windows(5).any(|w| w == b"<text"))
    })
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
    let mut raw = std::fs::read(path).ok()?;
    if matches!(raw.get(4..12), Some(b"ftypmif1" | b"ftypavis")) {
        let end = u32::from_be_bytes(raw[..4].try_into().ok()?) as usize;
        let (brands, _) = raw.get(16..end)?.as_chunks::<4>();
        if brands.contains(b"avif") {
            raw[8..12].copy_from_slice(b"avif");
        }
    }
    if raw.get(4..12) == Some(b"ftypavif") {
        return from_dynamic_image(decode_avif(&raw)?, None);
    }
    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    // Fully validate/decode once so corrupt/truncated files fall back cleanly.
    let decoded = image::load_from_memory(&raw).ok()?;
    if w <= 1200 && h <= 1600 && format == image::ImageFormat::Jpeg {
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
    let original = (w <= 1200
        && h <= 1600
        && matches!(
            format,
            image::ImageFormat::Png | image::ImageFormat::Gif | image::ImageFormat::WebP
        ))
    .then(|| Arc::new(raw));
    from_dynamic_image(decoded, original)
}

fn from_dynamic_image(
    img: image::DynamicImage,
    #[cfg_attr(not(test), allow(unused_variables))] original: Option<Arc<Vec<u8>>>,
) -> Option<Picture> {
    let img = if img.width() > 1200 || img.height() > 1600 {
        img.thumbnail(1200, 1600)
    } else {
        img
    };
    let width = img.width();
    let height = img.height();
    if width == 0 || height == 0 {
        return None;
    }
    #[cfg(test)]
    let raw = match original {
        Some(bytes) => bytes,
        None => {
            let mut png = Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).ok()?;
            Arc::new(png.into_inner())
        }
    };
    let raster = match img {
        image::DynamicImage::ImageLuma8(gray) => RawRaster {
            color: Arc::new(gray.into_raw()),
            alpha: None,
            width,
            height,
            color_space: ImageColorspace::Luma,
        },
        image::DynamicImage::ImageRgb8(rgb) => RawRaster {
            color: Arc::new(rgb.into_raw()),
            alpha: None,
            width,
            height,
            color_space: ImageColorspace::Rgb,
        },
        other => {
            let rgba = other.into_rgba8().into_raw();
            let pixels = (width as usize) * (height as usize);
            let mut color = Vec::with_capacity(pixels * 3);
            let mut alpha = Vec::with_capacity(pixels);
            let mut has_transparency = false;
            for px in rgba.as_chunks::<4>().0 {
                color.extend_from_slice(&px[..3]);
                alpha.push(px[3]);
                if px[3] != 255 {
                    has_transparency = true;
                }
            }
            RawRaster {
                color: Arc::new(color),
                alpha: has_transparency.then(|| Arc::new(alpha)),
                width,
                height,
                color_space: ImageColorspace::Rgb,
            }
        }
    };
    let image = KrillaImage::from_custom(raster, true).ok()?;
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
}
