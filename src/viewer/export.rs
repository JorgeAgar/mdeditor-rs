//! Print a snapshot, never the on-disk source or just the visible rows.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use markdown::{BOLD, CODE, ITALIC, Link, RichText, STRIKE};
use std::{
    fs,
    io::{self, Cursor, Write},
    process::Command,
};

impl Viewer {
    pub(super) fn export_pdf(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id;
        let base = tab.base_dir.clone();
        let doc = tab.doc.clone();
        let draft = tab
            .editor
            .as_ref()
            .filter(|e| e.buffer.stale)
            .map(|e| e.buffer.text.clone());
        let font = self.fonts.ui.to_string();
        let mono = self.fonts.mono.to_string();
        let dir = self
            .open_dialog_directory()
            .unwrap_or_else(|| PathBuf::from("."));
        let name = Path::new(tab.title.as_ref()).with_extension("pdf");
        let rx = cx.prompt_for_new_path(&dir, name.to_str());
        cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(path))) => {
                    smol::unblock(move || {
                        let doc = draft
                            .map(|s| Arc::new(markdown::parse_editor(&s)))
                            .unwrap_or(doc);
                        write_pdf(&path, &html(&doc, &base, &font, &mono))
                    })
                    .await
                }
                _ => Err(io::Error::other("Could not open the save dialog")),
            };
            this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == id) {
                    tab.warning = Some(match result {
                        Ok(()) => "PDF exported".into(),
                        Err(e) => format!("PDF export failed: {e}").into(),
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

fn write_pdf(path: &Path, html: &str) -> io::Result<()> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        return Err(io::Error::other("Choose a file ending in .pdf"));
    }
    let work = tempfile::tempdir()?;
    let dir = work.path();
    fs::write(dir.join("document.html"), html)?;
    let profile = reqwest::Url::from_file_path(dir.join("profile"))
        .map_err(|_| io::Error::other("Invalid temporary directory"))?;
    let mut output = None;
    for exe in [
        "libreoffice",
        "soffice",
        #[cfg(target_os = "macos")]
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        #[cfg(windows)]
        r"C:\Program Files\LibreOffice\program\soffice.com",
    ] {
        match Command::new(exe)
            .current_dir(dir)
            .arg(format!("-env:UserInstallation={profile}"))
            .args(["--headless", "--convert-to", "pdf", "document.html"])
            .output()
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => {
                output = Some(result?);
                break;
            }
        }
    }
    let output =
        output.ok_or_else(|| io::Error::other("Install LibreOffice Writer to export PDFs"))?;
    let pdf = fs::read(dir.join("document.pdf")).unwrap_or_default();
    if !output.status.success() || !pdf.starts_with(b"%PDF-") {
        return Err(io::Error::other(format!(
            "LibreOffice conversion failed. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(&pdf)?;
    file.persist(path)?;
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn rich(text: &RichText) -> String {
    let mut html = String::new();
    for span in &text.spans {
        let mut s = escape(&text.text[span.range.clone()]).replace('\n', "<br>");
        for (bit, tag) in [(BOLD, "b"), (ITALIC, "i"), (CODE, "code"), (STRIKE, "s")] {
            if span.style & bit != 0 {
                s = format!("<{tag}>{s}</{tag}>");
            }
        }
        if let Some(Link::Url(url)) = span.link.and_then(|id| text.links.get(id as usize))
            && ["https://", "http://", "mailto:"]
                .iter()
                .any(|p| url.starts_with(p))
        {
            s = format!("<a href=\"{}\">{s}</a>", escape(url));
        }
        html.push_str(&s);
    }
    html
}

fn html(doc: &Document, base: &Path, font: &str, mono: &str) -> String {
    // Keep family names inside quoted CSS strings, including names from the OS.
    let css = |name: &str| name.replace(['<', '>', '"', '\\', '\n', '\r'], "");
    let mut out = format!(
        r#"<html><head><meta charset="utf-8">
<style type="text/css">
p, h1, h2, h3, h4, h5, h6, li, th, td {{ font-family: "{}"; }}
code, pre {{ font-family: "{}"; }}
</style></head><body>"#,
        css(font),
        css(mono)
    );
    blocks(&mut out, &doc.blocks, base, font);
    out.push_str("</body></html>");
    out
}

fn blocks(out: &mut String, content: &[Block], base: &Path, font: &str) {
    use std::fmt::Write;
    for block in content {
        match block {
            Block::Paragraph(text) => write!(out, "<p>{}</p>", rich(text)).unwrap(),
            Block::Heading { level, text, .. } => {
                write!(out, "<h{level}>{}</h{level}>", rich(text)).unwrap()
            }
            Block::Code { code, .. } => write!(out, "<pre>{}</pre>", escape(code)).unwrap(),
            Block::Math(s) | Block::Mermaid(s) => {
                if let Some(image) = crate::graphics::print_image(block, font)
                    .and_then(|img| embedded(img.into(), 0.5))
                {
                    out.push_str(&image);
                } else {
                    write!(out, "<pre>{}</pre>", escape(s)).unwrap();
                }
            }
            Block::Rule => out.push_str("<hr>"),
            Block::Quote {
                blocks: children,
                callout,
            } => {
                out.push_str("<blockquote>");
                if let Some(kind) = callout {
                    write!(out, "<b>{kind:?}</b>").unwrap();
                }
                blocks(out, children, base, font);
                out.push_str("</blockquote>");
            }
            Block::Footnote {
                label,
                blocks: children,
            } => {
                write!(out, "<small>[{}]</small>", escape(label)).unwrap();
                blocks(out, children, base, font);
            }
            Block::List { start, items } => {
                if let Some(n) = start {
                    write!(out, "<ol start=\"{n}\">").unwrap();
                } else {
                    out.push_str("<ul>");
                }
                for item in items {
                    out.push_str("<li>");
                    if let Some(checked) = item.checked {
                        out.push_str(if checked { "[x] " } else { "[ ] " });
                    }
                    blocks(out, &item.blocks, base, font);
                    out.push_str("</li>");
                }
                out.push_str(if start.is_some() { "</ol>" } else { "</ul>" });
            }
            Block::Table { header, rows, .. } => {
                out.push_str("<table border=\"1\" cellpadding=\"5\">");
                for (tag, row) in
                    std::iter::once(("th", header)).chain(rows.iter().map(|r| ("td", r)))
                {
                    out.push_str("<tr>");
                    for cell in row {
                        write!(out, "<{tag}>{}</{tag}>", rich(cell)).unwrap();
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</table>");
            }
            Block::Images(images) => {
                for image in images {
                    let url = image.url.split(['#', '?']).next().unwrap_or_default();
                    let path = base.join(links::percent_decode(url));
                    let img = if url.contains("://") || !path.is_file() {
                        None
                    } else if path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
                    {
                        fs::read_to_string(path)
                            .ok()
                            .and_then(|s| crate::graphics::print_svg(&s))
                            .map(Into::into)
                    } else {
                        image::open(path).ok()
                    };
                    if let Some(tag) = img.and_then(|img| embedded(img, 1.)) {
                        out.push_str(&tag);
                    } else {
                        write!(
                            out,
                            "<p>[Image: {}]</p>",
                            escape(if image.alt.is_empty() {
                                &image.url
                            } else {
                                &image.alt
                            })
                        )
                        .unwrap();
                    }
                }
            }
        }
    }
}

fn embedded(img: image::DynamicImage, scale: f32) -> Option<String> {
    let img = if img.width() > 1200 || img.height() > 1600 {
        img.thumbnail(1200, 1600)
    } else {
        img
    };
    let width = (img.width() as f32
        * scale
            .min(600. / img.width() as f32)
            .min(800. / img.height() as f32))
    .round()
    .max(1.);
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(format!(
        "<p><img width=\"{width}\" src=\"data:image/png;base64,{}\"></p>",
        STANDARD.encode(png.into_inner())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(base: &Path) -> String {
        image::RgbImage::from_pixel(160, 90, image::Rgb([0, 128, 128]))
            .save(base.join("a b.png"))
            .unwrap();
        let doc = markdown::parse(
            "# Guía de imágenes\n\n**Saludos** desde Bogotá. *Texto* ~~viejo~~ `<b>` [web](https://example.org)\n\n![foto](a%20b.png)\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n> Una cita\n\n3. primero\n4. segundo\n\n---\n\n```txt\n<&>\n```\n\n$$x^2$$",
        );
        html(&doc, base, "Noto Sans", "Noto Sans Mono")
    }

    #[test]
    fn print_document_escapes_text_and_embeds_local_images() {
        let dir = tempfile::tempdir().unwrap();
        let page = sample(dir.path());
        for fragment in [
            "<h1>Guía",
            "<b>Saludos</b>",
            "<i>Texto</i>",
            "<s>viejo</s>",
            "<code>&lt;b&gt;</code>",
            "href=\"https://example.org\"",
            "width=\"160\"",
            "data:image/png;base64,iVBOR",
            "<th>A</th>",
            "<td>2</td>",
            "<blockquote>",
            "<ol start=\"3\">",
            "<hr>",
            "<pre>&lt;&amp;&gt;",
        ] {
            assert!(page.contains(fragment), "{fragment}");
        }
        let page = html(
            &markdown::parse(
                "![missing](https://example.org/test.png)\n\n[unsafe](javascript:alert)",
            ),
            dir.path(),
            "Test",
            "Mono",
        );
        assert!(page.contains("[Image: missing]"));
        assert!(!page.contains("javascript"));
        assert!(!page.contains("src="));
        assert_eq!(escape("\""), "&quot;");
        assert!(write_pdf(&dir.path().join("source.md"), "").is_err());
    }

    #[test]
    #[ignore = "requires LibreOffice Writer"]
    fn libreoffice_smoke() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::env::var_os("MDEDITOR_TEST_PDF")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.path().join("test.pdf"));
        write_pdf(&path, &sample(dir.path())).unwrap();
        assert!(fs::read(path).unwrap().starts_with(b"%PDF-"));
    }
}

#[test]
fn embedded_images_constrain_both_dimensions_and_preserve_density() {
    for (w, h, scale, width, expected) in [
        (321, 40, 1., 321, (321, 40)),
        (1200, 25, 0.5, 600, (1200, 25)),
        (1500, 100, 1., 600, (1200, 80)),
        (100, 2000, 1., 40, (80, 1600)),
        (200, 100, 0.5, 100, (200, 100)),
    ] {
        let tag = embedded(image::DynamicImage::new_rgb8(w, h), scale).unwrap();
        assert!(tag.contains(&format!("width=\"{width}\"")), "{w}x{h}");
        let data = tag
            .split_once("base64,")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let img = image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), expected);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn conversion_checks_status_signature_and_missing_executables() {
    use std::os::unix::fs::PermissionsExt;
    // Run in a child so the simulated Writer never changes PATH for parallel tests.
    const CHILD: &str = "MDEDITOR_CONVERTER_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let bin = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .env("PATH", bin.path())
            .args([
                "--exact",
                "viewer::export::conversion_checks_status_signature_and_missing_executables",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.PDF");
    fs::write(&path, "original").unwrap();
    let bin = PathBuf::from(std::env::var_os("PATH").unwrap());
    assert!(
        write_pdf(&path, "")
            .unwrap_err()
            .to_string()
            .contains("Install LibreOffice")
    );
    let exe = bin.join("soffice");
    for (data, code) in [("invalid", 0), ("%PDF-invalid", 1), ("%PDF-test", 0)] {
        fs::write(
            &exe,
            format!("#!/bin/sh\nprintf '%s' '{data}' > document.pdf\nexit {code}\n"),
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let result = write_pdf(&path, "test");
        if data == "%PDF-test" {
            result.unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), data);
        } else {
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        }
    }
    fs::write(bin.join("libreoffice"), "unexecutable").unwrap();
    assert_eq!(
        write_pdf(&path, "").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[cfg(all(test, unix))]
#[test]
fn remote_images_never_resolve_to_lookalike_local_files() {
    let dir = tempfile::tempdir().unwrap();
    // On Unix a directory can literally be named "https:".
    let folder = dir.path().join("https:/example.org");
    fs::create_dir_all(&folder).unwrap();
    image::RgbImage::new(10, 10)
        .save(folder.join("photo.png"))
        .unwrap();
    let doc = markdown::parse("![remote](https://example.org/photo.png)");
    let page = html(&doc, dir.path(), "Sans", "Mono");
    assert!(page.contains("[Image: remote]"));
    assert!(!page.contains("data:image"));
}
