//! Local image loading, SVG parsing, size capping and security path checks.
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

#[derive(Clone)]
pub enum PictureKind {
    Svg(Vec<u8>),
    Raster {
        bytes: Arc<Vec<u8>>,
        format: RasterFormat,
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
            PictureKind::Svg(b) => b,
            PictureKind::Raster { bytes, .. } => bytes,
        }
    }

    pub fn to_krilla_image(&self) -> Option<krilla::image::Image> {
        let PictureKind::Raster { bytes, format } = &self.kind else {
            return None;
        };
        let data: krilla::Data = bytes.clone().into();
        match format {
            RasterFormat::Png => krilla::image::Image::from_png(data, true).ok(),
            RasterFormat::Jpeg => krilla::image::Image::from_jpeg(data, true).ok(),
            RasterFormat::Gif => krilla::image::Image::from_gif(data, true).ok(),
            RasterFormat::Webp => krilla::image::Image::from_webp(data, true).ok(),
        }
    }
}

pub fn svg(bytes: Vec<u8>) -> Option<Picture> {
    let opts = usvg::Options::default();
    let tree = usvg::Tree::from_data(&bytes, &opts).ok()?;
    let size = tree.size();
    let width = f64::from(size.width());
    let height = f64::from(size.height());
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }
    Some(Picture {
        kind: PictureKind::Svg(bytes),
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

pub fn local(base: &Path, url: &str) -> Option<Picture> {
    let path = local_path(base, url)?;
    if !path.is_file() {
        return None;
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return svg(std::fs::read(path).ok()?);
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
        return as_png(decode_avif(&raw)?);
    }
    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    if w <= 1200
        && h <= 1600
        && let Some(raster_fmt) = match format {
            image::ImageFormat::Png => Some(RasterFormat::Png),
            image::ImageFormat::Jpeg => Some(RasterFormat::Jpeg),
            image::ImageFormat::Gif => Some(RasterFormat::Gif),
            image::ImageFormat::WebP => Some(RasterFormat::Webp),
            _ => None,
        }
    {
        // Fully validate the image before passing original bytes to krilla
        // (which decodes lazily on finish) so corrupt/truncated files fall back.
        image::load_from_memory(&raw).ok()?;
        let pic = Picture {
            kind: PictureKind::Raster {
                bytes: Arc::new(raw),
                format: raster_fmt,
            },
            width: f64::from(w),
            height: f64::from(h),
        };
        pic.to_krilla_image()?;
        return Some(pic);
    }
    as_png(image::load_from_memory(&raw).ok()?)
}

fn as_png(img: image::DynamicImage) -> Option<Picture> {
    let img = if img.width() > 1200 || img.height() > 1600 {
        img.thumbnail(1200, 1600)
    } else {
        img
    };
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    let pic = Picture {
        kind: PictureKind::Raster {
            bytes: Arc::new(png.into_inner()),
            format: RasterFormat::Png,
        },
        width: f64::from(img.width()),
        height: f64::from(img.height()),
    };
    pic.to_krilla_image()?;
    Some(pic)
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
}
