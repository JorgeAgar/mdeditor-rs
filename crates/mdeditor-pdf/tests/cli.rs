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
    let source = include_str!("../../../examples/demo.md");
    fs::write(dir.path().join("demo.md"), source).unwrap();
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
