use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mdeditor-pdf"))
}

#[test]
fn editor_protocol_and_cli_produce_pdfs() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("demo.md"),
        "# Title\n\nParagraph with **bold**, `code`, and $x^2$.\n\n| A | B |\n|---|---|\n| 1 | 2 |\n",
    )
    .unwrap();
    let result = cli()
        .current_dir(dir.path())
        .arg("demo.md")
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(
        fs::read(dir.path().join("demo.pdf"))
            .unwrap()
            .starts_with(b"%PDF-")
    );
    let mut child = cli()
        .args(["--protocol", "1", "--base-dir"])
        .arg(dir.path())
        .args([
            "--font",
            "DejaVu Sans",
            "--code-font",
            "DejaVu Sans Mono",
            "--page-size",
            "Letter",
            "--margin",
            "12mm",
            "-",
            "-o",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            br#"# Draft
#panic("must remain literal") ] \ #read("/etc/passwd")
"#,
        )
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert!(result.stdout.starts_with(b"%PDF-"));
    assert!(
        result
            .stdout
            .windows(b"/MediaBox [0 0 612 792]".len())
            .any(|w| w == b"/MediaBox [0 0 612 792]")
    );
}

#[test]
fn invalid_requests_preserve_files() {
    let dir = tempfile::tempdir().unwrap();
    for f in ["a.md", "a.pdf"] {
        fs::write(dir.path().join(f), "original").unwrap();
    }
    for args in [
        &["--protocol", "2", "a.md"][..],
        &["a.md", "--margin", "71mm"],
        &["a.md", "--page-size", "other"],
        &["a.md", "-o", "a.md"],
        &["a.pdf"],
        &["-"],
        &["--unknown"],
        &["--font"],
        &["missing.md", "-o", "a.pdf"],
    ] {
        let result = cli().current_dir(dir.path()).args(args).output().unwrap();
        assert!(!result.status.success(), "{args:?}");
        assert!(!result.stderr.is_empty());
    }
    for f in ["a.md", "a.pdf"] {
        assert_eq!(fs::read_to_string(dir.path().join(f)).unwrap(), "original");
    }
}

#[test]
fn file_and_stdin_can_replace_a_separate_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("report.pdf");
    fs::write(dir.path().join("notes.md"), "Notes").unwrap();
    for input in ["notes.md", "-"] {
        fs::write(&pdf, "previous").unwrap();
        let result = cli()
            .current_dir(dir.path())
            .args([
                input,
                "--output",
                "report.pdf",
                "--margin",
                "70mm",
                "--page-size",
                "A4",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        "Notes"
    );
}

#[test]
fn copied_code_keeps_the_original_characters() {
    let dir = tempfile::tempdir().unwrap();
    let token = "--project=department-reports-quarterly-archive-2026-final";
    let chain = format!("{}THE_END", "foo.bar.baz.qux.".repeat(12));
    let line = format!("BEGIN_{}END_OF_CODE", "1234567890_".repeat(14));
    fs::write(
        dir.path().join("code.md"),
        format!("`{token}`\n\n```txt\n{line}\n```\n\n```rust\n{chain}\n```"),
    )
    .unwrap();
    assert!(
        cli()
            .current_dir(dir.path())
            .arg("code.md")
            .status()
            .unwrap()
            .success()
    );
    // Exercise the PDF text layer on systems with Poppler installed.
    let output = match Command::new("pdftotext")
        .current_dir(dir.path())
        .args(["-layout", "code.pdf", "-"])
        .output()
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        result => result.unwrap(),
    };
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(token), "{text}");
    let joined = text.lines().map(str::trim).collect::<String>();
    assert!(joined.contains(&line), "{text}");
    assert!(joined.contains(&chain), "{text}");
}

#[test]
fn pdf_index_and_return_link_point_to_named_destinations() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("index.md"),
        "## Índice\n\n- [Rust](#rust)\n- [Missing](#absent)\n\n## Rust\n\n[Volver](#índice)\n",
    )
    .unwrap();
    let result = cli()
        .current_dir(dir.path())
        .args(["index.md", "-o", "-"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    let pdf = String::from_utf8_lossy(&result.stdout);
    // Outline bookmarks also have /Dest entries, but only annotations are clickable.
    assert_eq!(pdf.matches("/Subtype /Link").count(), 2);
    assert!(pdf.contains("/Dest (rust)"));
    assert!(pdf.contains("/Dest <C3AD6E64696365>")); // UTF-8 for índice
    assert!(pdf.contains("/Dests <<"));
}

#[test]
fn pdf_structure_preserves_heading_and_image_description() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("chart.svg"),
        include_bytes!("../../../assets/icon.svg"),
    )
    .unwrap();
    fs::write(
        dir.path().join("chart.md"),
        "# Chart\n\n![Monthly totals](chart.svg)\n\n- List\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n> Quote\n\n```\ncode\n```\n\nSee [^1].\n\n[^1]: Footnote",
    )
    .unwrap();
    let result = cli()
        .current_dir(dir.path())
        .args(["chart.md", "-o", "-"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let pdf = String::from_utf8_lossy(&result.stdout);
    for marker in [
        "/StructTreeRoot",
        "/S /H1",
        "/S /Figure",
        "/S /Div",
        "/S /Note",
        "/S /L\n",
        "/S /LI",
        "/S /LBody",
        "/S /Table",
        "/S /TR",
        "/S /TH",
        "/S /TD",
        "/S /BlockQuote",
        "/S /Code",
        "/Alt (Monthly totals)",
    ] {
        assert!(pdf.contains(marker), "missing {marker}");
    }
}

#[test]
fn arabic_text_has_a_contiguous_copy_span() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("arabic.md"), "مرحبا بالعالم").unwrap();
    assert!(
        cli()
            .current_dir(dir.path())
            .arg("arabic.md")
            .status()
            .unwrap()
            .success()
    );
    let output = match Command::new("pdftotext")
        .current_dir(dir.path())
        .args(["-enc", "UTF-8", "-layout", "arabic.pdf", "-"])
        .output()
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        result => result.unwrap(),
    };
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("مرحبا بالعالم"), "{text}");
}
