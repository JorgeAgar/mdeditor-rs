//! Only fixed templates are executable. Quote every user string with Typst's Repr.
use crate::Options;
use mdview_core::markdown::{Align, BOLD, Block, CODE, Document, ITALIC, Link, RichText, STRIKE};
use std::{
    collections::HashMap,
    fmt::Write,
    io::Cursor,
    path::{Path, PathBuf},
};
use typst::{
    foundations::{Bytes, Repr},
    syntax::{FileId, VirtualPath},
    visualize::{ExchangeFormat, RasterImage, SvgImage},
};

pub struct FontSet {
    pub fonts: typst_kit::fonts::Fonts,
    pub includes_system: bool,
}

#[derive(Default)]
pub struct Page {
    pub source: String,
    pub font: String,
    pub mono: String,
    pub images: HashMap<FileId, Bytes>,
    pub has_local_svg: bool,
    pub fonts: std::sync::OnceLock<FontSet>,
    diagram: std::sync::OnceLock<DiagramFont>,
}

pub fn document(doc: &Document, opts: &Options) -> Page {
    let mut page = Page {
        font: opts.font.clone(),
        mono: opts.mono.clone(),
        ..Default::default()
    };
    writeln!(
        page.source,
        r##"#set page(paper: "{}", margin: {}mm, numbering: "1")
#set text(font: ({}, "Libertinus Serif"), size: 11pt, fill: rgb("#222b38"))
#set par(leading: 0.65em)
#set heading(numbering: none)
#show heading: set text(fill: rgb("#16385b"))
#show link: set text(fill: rgb("#165fa3"))
#show raw: set text(font: ({}, "DejaVu Sans Mono"), size: 9pt)
// Boxes allow wrapping without putting invisible characters in copied code.
#show raw.line: it => {{
  let parts = it.text.matches(regex("\\S+|\\s+"))
  if not parts.any(p => p.text.clusters().len() > 24) {{ return it.body }}
  // One long run may span several syntax tokens.
  for part in parts {{
    let glyphs = part.text.clusters()
    if glyphs.len() <= 24 {{ text(part.text) }} else {{
      for chunk in glyphs.chunks(12) {{ box(text(chunk.join())) }}
    }}
  }}
}}
#set table(stroke: 0.5pt + rgb("#c7d0db"), inset: 5pt)
"##,
        opts.paper,
        opts.margin,
        opts.font.repr(),
        opts.mono.repr()
    )
    .unwrap();
    let mut headings = std::collections::HashSet::new();
    collect_headings(&doc.blocks, &mut headings);
    page.blocks(&doc.blocks, opts, &headings);
    page
}

type Headings<'a> = std::collections::HashSet<&'a str>;

fn collect_headings<'a>(blocks: &'a [Block], headings: &mut Headings<'a>) {
    for block in blocks {
        match block {
            Block::Heading { slug, .. } => {
                headings.insert(slug);
            }
            Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
                collect_headings(blocks, headings)
            }
            Block::List { items, .. } => {
                for item in items {
                    collect_headings(&item.blocks, headings);
                }
            }
            _ => {}
        }
    }
}

fn target(url: &str, headings: &Headings) -> Option<String> {
    if let Some(anchor) = url.strip_prefix('#').filter(|s| !s.is_empty()) {
        let id = percent_encoding::percent_decode_str(anchor)
            .decode_utf8()
            .ok()?
            .to_lowercase();
        return headings
            .contains(id.as_str())
            .then(|| format!("label({})", id.repr()));
    }
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|p| {
            url.get(..p.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(p))
        })
        .then(|| url.repr().to_string())
}

fn rich(text: &RichText, headings: &Headings) -> String {
    let mut out = String::new();
    for span in &text.spans {
        let value = &text.text[span.range.clone()];
        let mut expr = if span.style & CODE != 0 {
            format!("raw({})", value.repr())
        } else {
            format!("text({})", wrap_long_words(value).repr())
        };
        for (style, func) in [(BOLD, "strong"), (ITALIC, "emph"), (STRIKE, "strike")] {
            if span.style & style != 0 {
                expr = format!("{func}({expr})");
            }
        }
        if let Some(Link::Url(url)) = span.link.and_then(|i| text.links.get(i as usize))
            && let Some(dest) = target(url, headings)
        {
            expr = format!("link({dest}, {expr})");
        }
        write!(out, "#{expr}").unwrap();
    }
    out
}

struct Picture {
    bytes: Bytes,
    ext: &'static str,
    width: f64,
    height: f64,
}

fn svg(bytes: Vec<u8>) -> Option<Picture> {
    let bytes = Bytes::new(bytes);
    let img = SvgImage::new(bytes.clone()).ok()?;
    Some(Picture {
        bytes,
        ext: "svg",
        width: img.width(),
        height: img.height(),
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

fn local_path(base: &Path, url: &str) -> Option<PathBuf> {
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

fn local(base: &Path, url: &str) -> Option<Picture> {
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
    let raw = std::fs::read(path).ok()?;
    let reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w <= 1200
        && h <= 1600
        && let Some((exchange, ext)) = match format {
            image::ImageFormat::Png => Some((ExchangeFormat::Png, "png")),
            image::ImageFormat::Jpeg => Some((ExchangeFormat::Jpg, "jpg")),
            image::ImageFormat::Gif => Some((ExchangeFormat::Gif, "gif")),
            image::ImageFormat::WebP => Some((ExchangeFormat::Webp, "webp")),
            _ => None,
        }
    {
        let bytes = Bytes::new(raw);
        let raster = RasterImage::plain(bytes.clone(), exchange).ok()?;
        return Some(Picture {
            bytes,
            ext,
            width: raster.width().into(),
            height: raster.height().into(),
        });
    }
    let img = image::load_from_memory(&raw).ok()?;
    let img = if img.width() > 1200 || img.height() > 1600 {
        img.thumbnail(1200, 1600)
    } else {
        img
    };
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Picture {
        bytes: Bytes::new(png.into_inner()),
        ext: "png",
        width: img.width().into(),
        height: img.height().into(),
    })
}

// Give Typst soft break opportunities in long tokens. Keep link targets
// untouched and never break combining marks or emoji sequences apart.
fn wrap_long_words(text: &str) -> std::borrow::Cow<'_, str> {
    use unicode_segmentation::UnicodeSegmentation;
    if !text
        .split_whitespace()
        .any(|word| word.chars().count() > 48)
    {
        return text.into();
    }
    let mut result = String::new();
    for word in text.split_inclusive(char::is_whitespace) {
        if word.trim_end().chars().count() > 48 {
            for (i, g) in word.graphemes(true).enumerate() {
                if i != 0 && i % 16 == 0 && !g.trim().is_empty() {
                    result.push('\u{200b}');
                }
                result.push_str(g);
            }
        } else {
            result.push_str(word);
        }
    }
    result.into()
}

// Merman clips labels to their measured width. Use the same font files
// Typst will use to shape SVG text, including the bundled fallback.
struct DiagramFont {
    family: String,
    measure: Option<mdeditor_graphics::NativeFontContext>,
}

impl DiagramFont {
    fn new(fonts: &typst_kit::fonts::Fonts, requested: &str) -> Self {
        use typst::text::{FontVariant, FontWeight};
        let family = if fonts.book.contains_family(&requested.to_lowercase()) {
            requested
        } else {
            "Libertinus Serif"
        };
        let key = family.to_lowercase();
        let faces = [FontWeight::REGULAR, FontWeight::BOLD]
            .into_iter()
            .filter_map(|weight| {
                let id = fonts.book.select(
                    &key,
                    FontVariant {
                        weight,
                        ..Default::default()
                    },
                )?;
                Some(fonts.fonts.get(id)?.get()?.data().to_vec())
            });
        let measure = mdeditor_graphics::native_font_context(faces);
        Self {
            family: family.to_owned(),
            measure,
        }
    }

    fn render(&self, source: &str) -> Result<String, String> {
        let background = "#ffffde";
        let config = serde_json::json!({
            "theme":"default", "fontFamily":self.family,
            "themeVariables":{
                "fontFamily":self.family,
                "clusterBkg":background,
                "actorLineColor":"#bdc6d1"
            }
        });
        mdeditor_graphics::mermaid_svg_with_titles(
            source,
            config,
            self.measure.as_ref(),
            background,
        )
    }
}

impl Page {
    fn diagram_font(&self, requested: &str) -> &DiagramFont {
        self.diagram.get_or_init(|| {
            let set = self.fonts.get_or_init(|| {
                let embedded = typst_kit::fonts::Fonts::searcher()
                    .include_system_fonts(false)
                    .search();
                if embedded.book.contains_family(&requested.to_lowercase()) {
                    FontSet {
                        fonts: embedded,
                        includes_system: false,
                    }
                } else {
                    FontSet {
                        fonts: typst_kit::fonts::Fonts::searcher().search(),
                        includes_system: true,
                    }
                }
            });
            DiagramFont::new(&set.fonts, requested)
        })
    }

    fn picture(&mut self, img: Picture, alt: &str, opts: &Options) {
        let name = format!("image{}.{}", self.images.len(), img.ext);
        self.images
            .insert(FileId::new(None, VirtualPath::new(&name)), img.bytes);
        // Retain the preview's 600 × 800 CSS pixel limit, and shrink
        // further for large margins. Convert millimetres to PDF points.
        let (w, h) = if opts.paper == "a4" {
            (210., 297.)
        } else {
            (215.9, 279.4)
        };
        let room = |mm: f64| (mm - 2. * f64::from(opts.margin)) * 72. / 25.4;
        let width = (img.width * 0.75)
            .min(450.)
            .min(room(w))
            .min(room(h).min(600.) * img.width / img.height);
        write!(
            self.source,
            r#"#align(center, image("{name}", width: {width}pt, alt: {}))"#,
            alt.repr()
        )
        .unwrap();
    }

    fn blocks(&mut self, blocks: &[Block], opts: &Options, headings: &Headings) {
        for block in blocks {
            let out = &mut self.source;
            match block {
                Block::Heading { level, text, slug } => {
                    write!(out, "#heading(level: {level})[{}]", rich(text, headings)).unwrap();
                    if !slug.is_empty() {
                        write!(out, "#label({})", slug.repr()).unwrap();
                    }
                }
                Block::Paragraph(text) => out.push_str(&rich(text, headings)),
                Block::Rule => out.push_str("#line(length: 100%)"),
                Block::Code { lang, code, .. } => write!(
                    out,
                    "#raw({}, block: true, lang: {})",
                    code.repr(),
                    lang.repr()
                )
                .unwrap(),
                Block::Quote { callout, blocks } => {
                    out.push_str("#block(inset: (left: 12pt), stroke: (left: 2pt + gray))[");
                    if let Some(kind) = callout {
                        write!(out, "#strong[{:?}] ", kind).unwrap();
                    }
                    self.blocks(blocks, opts, headings);
                    self.source.push(']');
                }
                Block::Footnote { label, blocks } => {
                    write!(out, "#super({}) ", label.repr()).unwrap();
                    self.blocks(blocks, opts, headings);
                }
                Block::List { start, items } => {
                    if let Some(n) = start {
                        write!(out, "#enum(start: {n},").unwrap()
                    } else {
                        out.push_str("#list(")
                    }
                    for item in items {
                        self.source.push('[');
                        if let Some(done) = item.checked {
                            self.source.push_str(if done {
                                r#"#text("[x] ")"#
                            } else {
                                r#"#text("[ ] ")"#
                            });
                        }
                        self.blocks(&item.blocks, opts, headings);
                        self.source.push_str("],");
                    }
                    self.source.push(')');
                }
                Block::Table {
                    aligns,
                    header,
                    rows,
                } => {
                    write!(out, "#table(columns: {}, align: (", header.len()).unwrap();
                    for align in aligns {
                        out.push_str(match align {
                            Align::Right => "right,",
                            Align::Center => "center,",
                            _ => "left,",
                        });
                    }
                    out.push_str("),table.header(");
                    for cell in header {
                        write!(out, "[#strong[{}]],", rich(cell, headings)).unwrap();
                    }
                    out.push_str("),");
                    for cell in rows.iter().flatten() {
                        write!(out, "[{}],", rich(cell, headings)).unwrap();
                    }
                    out.push(')');
                }
                Block::Math(s) | Block::Mermaid(s) => {
                    let pic =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match block {
                            Block::Math(_) => {
                                mdeditor_graphics::math_svg(19.36, s, [0.1, 0.1, 0.1])
                            }
                            _ => self.diagram_font(&opts.font).render(s),
                        }))
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|s| svg(s.into_bytes()));
                    if let Some(img) = pic {
                        self.picture(img, s, opts)
                    } else {
                        write!(self.source, "#raw({}, block: true)", s.repr()).unwrap()
                    }
                }
                Block::Images(images) => {
                    for image in images {
                        let alt = if image.alt.is_empty() {
                            &image.url
                        } else {
                            &image.alt
                        };
                        let dest = image.link.as_deref().and_then(|url| target(url, headings));
                        if let Some(ref url) = dest {
                            write!(self.source, "#link({url})[").unwrap();
                        }
                        if let Some(pic) = local(&opts.base, &image.url) {
                            // Local SVG text can request fonts absent from the generated markup.
                            self.has_local_svg |= pic.ext == "svg";
                            self.picture(pic, alt, opts);
                        } else {
                            write!(self.source, "#text({})", format!("[Image: {alt}]").repr())
                                .unwrap()
                        }
                        if dest.is_some() {
                            self.source.push(']');
                        }
                        self.source.push('\n');
                    }
                }
            }
            self.source.push_str("\n\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdview_core::markdown::parse_editor;

    fn sample(base: &Path, src: &str) -> Page {
        document(
            &parse_editor(src),
            &Options {
                base: base.into(),
                font: "Test".into(),
                mono: "Mono".into(),
                margin: 20,
                paper: "a4",
            },
        )
    }

    #[test]
    fn mixed_case_external_links_keep_pdf_annotations() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        let page = sample(
            dir.path(),
            "[web](HTTPS://example.org/AbC) [email](MailTo:User@example.org) [skip](file:///tmp/b) [bad](javascript:alert)\n\n[![logo](b.png)](hTtP://example.org/Logo)",
        );
        let bytes = crate::world::compile(page).unwrap();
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
    fn local_svg_reuses_the_system_catalog_loaded_for_diagrams() {
        let mut page = Page {
            has_local_svg: true,
            ..Default::default()
        };
        page.diagram_font("Noto Sans");
        let cached = page.fonts.get().unwrap();
        assert!(cached.includes_system);
        // The compiler should take ownership of these slots. Repeating
        // discovery would yield the same families in a new allocation.
        let slots = cached.fonts.fonts.as_ptr();
        let resolved = crate::world::resolve_fonts(&mut page);
        assert_eq!(resolved.fonts.as_ptr(), slots);
    }

    #[test]
    fn local_svg_fonts_are_considered_even_with_ascii_markup() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("chart.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40"><text x="10" y="25" font-family="Noto Sans">Hello SVG</text></svg>"#).unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        for (name, system) in [("chart.svg", true), ("b.png", false)] {
            for cached in [false, true] {
                let mut page = sample(dir.path(), &format!("![Chart]({name})"));
                page.font = "Libertinus Serif".into();
                page.mono = "DejaVu Sans Mono".into();
                assert_eq!(page.images.len(), 1);
                if cached {
                    page.diagram_font(&page.font);
                    assert!(!page.fonts.get().unwrap().includes_system);
                }
                let fonts = crate::world::resolve_fonts(&mut page);
                let expected = typst_kit::fonts::Fonts::searcher()
                    .include_system_fonts(system)
                    .search();
                assert_eq!(
                    fonts.fonts.len(),
                    expected.fonts.len(),
                    "{name} cached={cached}"
                );
            }
        }
    }

    #[test]
    fn links_and_code_survive_export() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("b.png"))
            .unwrap();
        let token = "abcdef".repeat(30);
        let page = sample(
            dir.path(),
            &format!(
                "[![b](b.png)](https://example.org)\n\n[![remote](https://example.org/b.png)](https://example.org/runs)\n\n[Go](#Section) [nested](#section-1) [missing](#absent)\n\n## Section\n\n> - parent\n>   ## Section\n\n`{token}`\n\n```txt\n{token}\n```"
            ),
        );
        assert!(page.source.contains("https://example.org\""));
        assert!(page.source.contains("https://example.org/runs"));
        assert_eq!(page.source.matches("link(label(").count(), 2);
        assert_eq!(page.source.matches("#label(").count(), 2);
        assert!(!page.source.contains("absent"));
        assert!(!page.source.contains("\u{200b}".repr().trim_matches('"')));
        assert!(crate::world::compile(page).unwrap().starts_with(b"%PDF-"));
    }

    #[test]
    fn print_document_escapes_text_and_embeds_local_images() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbImage::from_pixel(160, 90, image::Rgb([0, 128, 128]))
            .save(dir.path().join("a b.png"))
            .unwrap();
        let page = sample(
            dir.path(),
            "# Guía de imágenes\n\n**Saludos** desde Bogotá. *Texto* ~~viejo~~ `<b>` [web](https://example.org)\n\n![foto](a%20b.png)\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n> Una cita\n\n3. primero\n4. segundo\n\n---\n\n```txt\n<&>\n```\n\n$$x^2$$\n\n```mermaid\nflowchart TD\n A --> B\n```",
        );
        for fragment in [
            "#heading(level: 1)",
            "strong(text(\"Saludos\"))",
            "emph(text(\"Texto\"))",
            "strike(text(\"viejo\"))",
            "raw(\"<b>\")",
            "link(\"https://example.org\"",
            "width: 120pt",
            "table.header(",
            "#text(\"2\")",
            "#block(inset:",
            "#enum(start: 3,",
            "#line(length:",
            "raw(\"<&>",
        ] {
            assert!(
                page.source.contains(fragment),
                "{fragment}: {}",
                page.source
            );
        }
        assert_eq!(page.images.len(), 3);
        assert!(crate::world::compile(page).unwrap().starts_with(b"%PDF-"));
        let page = sample(
            dir.path(),
            "![missing](https://example.org/test.png)\n\n[unsafe](javascript:alert)",
        );
        assert!(page.source.contains("[Image: missing]"));
        assert!(!page.source.contains("javascript"));
        assert!(page.images.is_empty());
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
            let page = sample(dir.path(), "![test](test.png)");
            assert!(
                page.source.contains(&format!("width: {width}pt")),
                "{w}x{h}"
            );
            let img = image::load_from_memory(page.images.values().next().unwrap()).unwrap();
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
        let page = sample(dir.path(), "![photo](photo.jpg)");
        assert!(page.source.contains("image0.jpg"), "{}", page.source);
        assert_eq!(page.images.values().next().unwrap().as_slice(), original);
        assert!(crate::world::compile(page).unwrap().starts_with(b"%PDF-"));

        // A valid JPEG header followed by truncated/corrupt data falls back.
        let bad_path = dir.path().join("broken.jpg");
        std::fs::write(&bad_path, &original[..16]).unwrap();
        let bad = sample(dir.path(), "![broken](broken.jpg)");
        assert!(bad.source.contains("[Image: broken]"));
        assert!(bad.images.is_empty());
    }

    #[test]
    fn svg_scales_to_printable_area_and_broken_images_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagram.svg");
        std::fs::write(&path,r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="200"><rect width="100" height="100"/></svg>"#).unwrap();
        let doc = parse_editor("![diagram](diagram.svg)");
        let mut opts = Options {
            base: dir.path().into(),
            font: "Inter".into(),
            mono: "Mono".into(),
            margin: 70,
            paper: "a4",
        };
        let page = document(&doc, &opts);
        assert!(page.source.contains("width: 198.425"));
        assert_eq!(page.images.len(), 1);
        opts.paper = "us-letter";
        assert!(document(&doc, &opts).source.contains("width: 215.149"));
        std::fs::write(path, "invalid").unwrap();
        assert!(document(&doc, &opts).source.contains("[Image: diagram]"));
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
        let page = sample(dir.path(), "![remote](https://example.org/photo.png)");
        // A scheme-relative URL can also name a real file on Unix.
        let url = format!("/{}", folder.join("photo.png").display());
        assert!(local(dir.path(), &url).is_none());
        assert!(page.source.contains("[Image: remote]"));
        assert!(page.images.is_empty());
    }
}

#[cfg(test)]
mod diagrams {
    use super::*;
    use mdview_core::markdown::parse_editor;

    fn render(source: &str, font: &str) -> String {
        let doc = parse_editor(&format!("```mermaid\n{source}\n```"));
        let page = document(
            &doc,
            &Options {
                base: ".".into(),
                font: font.into(),
                mono: "Mono".into(),
                margin: 20,
                paper: "a4",
            },
        );
        String::from_utf8(page.images.into_values().next().unwrap().to_vec()).unwrap()
    }

    #[test]
    fn state_labels_use_actual_font_metrics() {
        let source = "stateDiagram-v2\n    Pendiente --> Confirmado: confirmación recibida";
        let serif = render(source, "Libertinus Serif");
        let mono = render(source, "DejaVu Sans Mono");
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
        assert!(page.contains("Libertinus Serif"));
        assert!(!page.contains("Missing Font 90412"));
    }

    #[test]
    fn subgraph_heading_is_painted_above_edges() {
        let svg = render(
            "flowchart TB\n A --> B\n subgraph Plataforma[Plataforma de comercio]\n B --> C\n end",
            "Libertinus Serif",
        );
        assert!(
            svg.find("class=\"cluster-label\"").unwrap() > svg.find("class=\"edgePaths\"").unwrap()
        );
    }
}

#[test]
fn long_unbroken_words_can_wrap_without_changing_link_targets() {
    let short = "a".repeat(48);
    assert_eq!(wrap_long_words(&short), short);
    let emoji = "👩🏽‍💻";
    let sample = format!("{}{} {} short", "a".repeat(15), emoji.repeat(36), short);
    let wrapped = wrap_long_words(&sample);
    assert_eq!(wrapped.matches(emoji).count(), 36);
    assert_eq!(wrapped.matches('\u{200b}').count(), 3);
    assert_eq!(wrapped.replace('\u{200b}', ""), sample);
    let word = "abcdefghij".repeat(30);
    let url = format!("https://example.org/{word}");
    let doc = mdview_core::markdown::parse_editor(&format!("[{word}]({url})"));
    let Block::Paragraph(t) = &doc.blocks[0] else {
        panic!()
    };
    let code = rich(t, &Headings::new());
    assert!(code.contains(&url));
    assert!(!code.contains(&format!("text({})", word.repr())));
    assert!(code.contains("\u{200b}".repr().trim_matches('"')));
}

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
