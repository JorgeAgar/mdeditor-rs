//! Print a snapshot, never the on-disk source or just the visible rows.
use super::*;
use std::{
    fs,
    io::{self, Read, Write},
    process::{Command, Stdio},
};

const PDF_ERROR: &str = "PDF export failed:";

impl Viewer {
    pub(super) fn show_pdf_toast(&mut self, cx: &mut Context<Self>) {
        // Replacing the task cancels the previous dismissal timer.
        self.pdf_toast = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |this, cx| {
                this.pdf_toast = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn render_pdf_toast(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use settings::ToastPosition::*;
        let toast = div().absolute();
        let toast = match self.prefs.toast_position {
            TopLeft => toast.top_4().left_4(),
            TopRight => toast.top_4().right_4(),
            BottomLeft => toast.bottom_4().left_4(),
            BottomRight => toast.bottom_4().right_4(),
        };
        toast
            .id("pdf-toast")
            .debug_selector(|| "pdf-toast".into())
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .rounded_lg()
            .shadow_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg)
            .text_color(theme.fg)
            .text_size(px(14.))
            .child(div().text_color(theme.tip).child("✓"))
            .child("PDF exported")
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.pdf_toast = None;
                cx.notify();
            }))
    }

    pub(super) fn export_pdf(&mut self, cx: &mut Context<Self>) {
        if self.tabs.active().is_none() {
            return;
        }
        let helper = match resolve_helper(cx) {
            Ok(helper) => helper,
            Err(e) => {
                if let Some(tab) = self.tabs.active_mut() {
                    tab.warning = Some(format!("{PDF_ERROR} {e}").into());
                    cx.notify();
                }
                return;
            }
        };
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id;
        let base = tab.base_dir.clone();
        let source = tab.path.clone();
        let stamp = tab.mtime;
        let draft = tab.editor.as_ref().map(|e| e.buffer.text.clone());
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
                        if !path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                        {
                            return Err(io::Error::other("Choose a file ending in .pdf"));
                        }
                        let text = match draft {
                            Some(text) => text.into_bytes(),
                            None => {
                                let bytes = fs::read(&source)?;
                                if modified(&source) != stamp {
                                    return Err(io::Error::other(
                                        "File changed on disk. Reload before exporting.",
                                    ));
                                }
                                bytes
                            }
                        };
                        run(&helper, &path, &text, &base, &font, &mono)
                    })
                    .await
                }
                _ => Err(io::Error::other("Could not open the save dialog")),
            };
            this.update(cx, |this, cx| {
                this.finish_pdf_export(id, result, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn finish_pdf_export(
        &mut self,
        id: u64,
        result: io::Result<()>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            match result {
                Ok(()) => {
                    if tab
                        .warning
                        .as_ref()
                        .is_some_and(|w| w.starts_with(PDF_ERROR))
                    {
                        tab.warning = None;
                    }
                    self.show_pdf_toast(cx);
                }
                Err(e) => {
                    tab.warning = Some(format!("{PDF_ERROR} {e}").into());
                    cx.notify();
                }
            }
        }
    }
}

const MISSING: &str = "Install mdeditor-pdf beside mdeditor or on PATH to export PDFs";

#[cfg(test)]
struct TestHelper(Option<PathBuf>);

#[cfg(test)]
impl gpui::Global for TestHelper {}

#[cfg(test)]
pub(super) fn set_test_helper(cx: &mut App, path: Option<PathBuf>) {
    cx.set_global(TestHelper(path));
}

fn resolve_helper(cx: &App) -> io::Result<PathBuf> {
    #[cfg(test)]
    if let Some(TestHelper(path)) = cx.try_global::<TestHelper>() {
        return path.clone().ok_or_else(|| io::Error::other(MISSING));
    }
    #[cfg(not(test))]
    let _ = cx;
    find_helper()
}

fn find_helper() -> io::Result<PathBuf> {
    let name = format!("mdeditor-pdf{}", std::env::consts::EXE_SUFFIX);
    let sibling = std::env::current_exe()?.with_file_name(&name);
    // Never implicitly search a document's working directory, even on Windows.
    std::iter::once(sibling)
        .chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(&name)),
        )
        .find(|p| p.is_file())
        .ok_or_else(|| io::Error::other(MISSING))
}

fn run(
    helper: &Path,
    path: &Path,
    text: &[u8],
    base: &Path,
    font: &str,
    mono: &str,
) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    let mut cmd = Command::new(helper);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .args(["--protocol", "1", "--base-dir"])
        .arg(base)
        .args(["--font", font, "--code-font", mono, "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(file.reopen()?)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::other(MISSING)
            } else {
                e
            }
        })?;
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        let sent = scope.spawn(move || stdin.write_all(text));
        let result = child.wait_with_output()?;
        if !result.status.success() {
            return Err(io::Error::other(format!(
                "mdeditor-pdf: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )));
        }
        sent.join().unwrap()
    });
    output?;
    let mut signature = [0; 5];
    file.read_exact(&mut signature)?;
    if &signature != b"%PDF-" {
        return Err(io::Error::other("Invalid PDF from mdeditor-pdf"));
    }
    file.persist(path)?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn conversion_checks_status_signature_and_missing_executables() {
    use std::os::unix::fs::PermissionsExt;
    // Run in a child so the simulated helper never changes PATH for parallel tests.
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
        find_helper()
            .unwrap_err()
            .to_string()
            .contains("Install mdeditor-pdf")
    );
    assert!(
        run(
            &bin.join("mdeditor-pdf"),
            &path,
            b"",
            Path::new("."),
            "UI",
            "Mono"
        )
        .unwrap_err()
        .to_string()
        .contains("Install mdeditor-pdf")
    );
    let exe = bin.join("mdeditor-pdf");
    for (data, code) in [("invalid", 0), ("%PDF-invalid", 1), ("%PDF-test", 0)] {
        fs::write(
            &exe,
            format!("#!/bin/sh\nread -r draft || :\n[ \"$draft\" = test ] || exit 2\n[ \"$*\" = '--protocol 1 --base-dir . --font UI --code-font Mono - -o -' ] || exit 3\nprintf '%s' '{data}'\nexit {code}\n"),
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(find_helper().unwrap(), exe);
        let result = run(&exe, &path, b"test", Path::new("."), "UI", "Mono");
        if data == "%PDF-test" {
            result.unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), data);
        } else {
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        }
    }
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        run(
            &bin.join("mdeditor-pdf"),
            &path,
            b"",
            Path::new("."),
            "UI",
            "Mono"
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::PermissionDenied
    );
}
