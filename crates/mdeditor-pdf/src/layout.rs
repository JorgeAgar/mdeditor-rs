//! Only fixed templates are executable. Quote every user string with Typst's Repr.
use crate::Options;
use mdview_core::markdown::{Align, BOLD, Block, CODE, Document, ITALIC, Link, RichText, STRIKE};
use std::{collections::HashMap, fmt::Write, io::Cursor, path::Path};
use typst::{
    foundations::{Bytes, Repr},
    syntax::{FileId, VirtualPath},
    visualize::SvgImage,
};

#[derive(Default)]
pub struct Page {
    pub source: String,
    pub images: HashMap<FileId, Bytes>,
}

pub fn document(doc: &Document, opts: &Options) -> Page {
    let mut page = Page::default();
    writeln!(
        page.source,
        r##"#set page(paper: "{}", margin: {}mm, numbering: "1")
#set text(font: ({}, "Libertinus Serif"), size: 11pt, fill: rgb("#222b38"))
#set par(leading: 0.65em)
#set heading(numbering: none)
#show heading: set text(fill: rgb("#16385b"))
#show link: set text(fill: rgb("#165fa3"))
#show raw: set text(font: ({}, "DejaVu Sans Mono"), size: 9pt)
#set table(stroke: 0.5pt + rgb("#c7d0db"), inset: 5pt)
"##,
        opts.paper,
        opts.margin,
        opts.font.repr(),
        opts.mono.repr()
    )
    .unwrap();
    page.blocks(&doc.blocks, opts);
    page
}

fn rich(text: &RichText) -> String {
    let mut out = String::new();
    for span in &text.spans {
        let value = &text.text[span.range.clone()];
        let mut expr = if span.style & CODE != 0 {
            format!("raw({})", value.repr())
        } else {
            format!("text({})", value.repr())
        };
        for (style, func) in [(BOLD, "strong"), (ITALIC, "emph"), (STRIKE, "strike")] {
            if span.style & style != 0 {
                expr = format!("{func}({expr})");
            }
        }
        if let Some(Link::Url(url)) = span.link.and_then(|i| text.links.get(i as usize))
            && ["https://", "http://", "mailto:"]
                .iter()
                .any(|p| url.starts_with(p))
        {
            expr = format!("link({}, {expr})", url.repr());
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

fn local(base: &Path, url: &str) -> Option<Picture> {
    let name = url.split(['?', '#']).next()?;
    let decoded = percent_encoding::percent_decode_str(name)
        .decode_utf8()
        .ok()?;
    if decoded.contains("://") || decoded.starts_with("//") || decoded.starts_with(r"\\") {
        return None;
    }
    let path = base.join(decoded.as_ref());
    if !path.is_file() {
        return None;
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return svg(std::fs::read(path).ok()?);
    }
    let img = image::open(path).ok()?;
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

impl Page {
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

    fn blocks(&mut self, blocks: &[Block], opts: &Options) {
        for block in blocks {
            let out = &mut self.source;
            match block {
                Block::Heading { level, text, .. } => {
                    write!(out, "#heading(level: {level})[{}]", rich(text)).unwrap()
                }
                Block::Paragraph(text) => out.push_str(&rich(text)),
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
                    self.blocks(blocks, opts);
                    self.source.push(']');
                }
                Block::Footnote { label, blocks } => {
                    write!(out, "#super({}) ", label.repr()).unwrap();
                    self.blocks(blocks, opts);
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
                        self.blocks(&item.blocks, opts);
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
                        write!(out, "[#strong[{}]],", rich(cell)).unwrap();
                    }
                    out.push_str("),");
                    for cell in rows.iter().flatten() {
                        write!(out, "[{}],", rich(cell)).unwrap();
                    }
                    out.push(')');
                }
                Block::Math(s) | Block::Mermaid(s) => {
                    let pic = std::panic::catch_unwind(|| match block {
                        Block::Math(_) => mdeditor_graphics::math_svg(19.36, s, [0.1, 0.1, 0.1]),
                        _ => mdeditor_graphics::mermaid_svg(
                            s,
                            serde_json::json!({"theme":"default","fontFamily":opts.font}),
                            None,
                        ),
                    })
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|s| svg(s.into_bytes()));
                    if let Some(img) = pic {
                        self.picture(img, s, opts)
                    } else {
                        write!(out, "#raw({}, block: true)", s.repr()).unwrap()
                    }
                }
                Block::Images(images) => {
                    for image in images {
                        let alt = if image.alt.is_empty() {
                            &image.url
                        } else {
                            &image.alt
                        };
                        if let Some(pic) = local(&opts.base, &image.url) {
                            self.picture(pic, alt, opts)
                        } else {
                            write!(self.source, "#text({})", format!("[Image: {alt}]").repr())
                                .unwrap()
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
