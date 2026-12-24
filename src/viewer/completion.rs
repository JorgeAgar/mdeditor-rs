//! Local image destinations in the active edit line.
use super::*;
use buffer::Buffer;

#[derive(Default)]
pub(super) struct Completion {
    scan: Option<gpui::Task<()>>,
    menu: Option<Menu>,
}

impl Completion {
    pub(super) fn dismiss(&mut self, cx: &mut Context<Viewer>) {
        self.scan = None;
        if self.menu.take().is_some() {
            cx.notify();
        }
    }
}

struct Menu {
    needs_layout: bool,
    tab: u64,
    head: usize,
    items: Vec<String>,
    selected: usize,
}

fn destination(b: &Buffer) -> Option<&str> {
    if !b.selection().is_empty() || b.marked.is_some() {
        return None;
    }
    let line = &b.text[b.lines[b.row(b.head)]..b.head];
    let (before, path) = line.rsplit_once("](")?;
    let (prefix, alt) = before.rsplit_once("![")?;
    if prefix.ends_with('\\')
        || alt.contains(']')
        || path.contains([')', '(', ':', '"', '\\'])
        || path.starts_with('/')
    {
        return None;
    }
    Some(path)
}

fn suggestions(base: &Path, path: &str) -> Vec<String> {
    let (dir, prefix) = path.rsplit_once('/').unwrap_or(("", path));
    let prefix = links::percent_decode(prefix).to_lowercase();
    let dir = links::percent_decode(dir);
    if Path::new(&dir).is_absolute() {
        return vec![];
    }
    let mut items = Vec::new();
    for entry in std::fs::read_dir(base.join(dir))
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(mut name) = entry.file_name().into_string() else {
            continue;
        };
        let lower = name.to_lowercase();
        if !lower.starts_with(&prefix) || name.starts_with('.') && !prefix.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.path().metadata() else {
            continue;
        };
        if meta.is_dir() {
            name.push('/');
        } else if !meta.is_file()
            || !matches!(
                lower.rsplit_once('.'),
                Some((
                    _,
                    "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "ico" | "avif"
                ))
            )
        {
            continue;
        }
        items.push(name);
    }
    items.sort_by_cached_key(|name| (!name.ends_with('/'), name.to_lowercase()));
    items
}

fn accept(b: &mut Buffer, name: &str) {
    let Some(path) = destination(b) else { return };
    let leaf = path.rsplit('/').next().unwrap();
    let mut encoded = String::new();
    for ch in name.chars() {
        if ch.is_ascii() && !ch.is_ascii_alphanumeric() && !"-_./~".contains(ch) {
            use std::fmt::Write;
            write!(encoded, "%{:02X}", ch as u8).unwrap();
        } else {
            encoded.push(ch);
        }
    }
    b.edit(b.head - leaf.len()..b.head, &encoded);
}

impl Viewer {
    pub(super) fn complete_image(&mut self, cx: &mut Context<Self>) {
        self.completion = Default::default();
        let Some(tab) = self
            .tabs
            .active()
            .filter(|t| !t.path.as_os_str().is_empty())
        else {
            return;
        };
        let Some(ed) = tab.editor.as_ref() else {
            return;
        };
        if ed.live.as_ref().is_some_and(|l| l.code.is_some()) {
            return;
        }
        let Some(path) = destination(&ed.buffer).map(str::to_owned) else {
            return;
        };
        let base = tab.base_dir.clone();
        let head = ed.buffer.head;
        let tab = tab.id;
        // Replacing this task cancels delivery of earlier scans.
        self.completion.scan = Some(cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move { suggestions(&base, &path) })
                .await;
            if !items.is_empty() {
                this.update(cx, |this, cx| {
                    this.completion.menu = Some(Menu {
                        tab,
                        head,
                        items,
                        selected: 0,
                        needs_layout: true,
                    });
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    fn active_menu(&self) -> Option<(&Menu, &Editor)> {
        let menu = self.completion.menu.as_ref()?;
        let tab = self.tabs.active()?;
        let ed = tab.editor.as_deref()?;
        (tab.id == menu.tab
            && ed.buffer.head == menu.head
            && (ed.source || ed.live.is_some())
            && destination(&ed.buffer).is_some())
        .then_some((menu, ed))
    }

    pub(super) fn completion_key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if self.active_menu().is_none() || key.modifiers != Default::default() {
            self.completion = Default::default();
            return false;
        }
        let menu = self.completion.menu.as_mut().unwrap();
        let count = menu.items.len();
        match key.key.as_str() {
            "down" => menu.selected = (menu.selected + 1) % count,
            "up" => menu.selected = menu.selected.checked_sub(1).unwrap_or(count - 1),
            "tab" | "enter" => {
                let name = menu.items[menu.selected].clone();
                self.completion = Default::default();
                accept(&mut self.editor().unwrap().buffer, &name);
                self.reveal_caret();
                if name.ends_with('/') {
                    self.complete_image(cx);
                }
            }
            "escape" => self.completion = Default::default(),
            _ => {
                self.completion = Default::default();
                cx.notify();
                return false;
            }
        }
        cx.notify();
        true
    }

    pub(super) fn image_menu(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.panel.is_some()
            || self.menu.is_some()
            || self.tabs.active()?.confirm_close.is_some()
        {
            return None;
        }
        // The scan may finish before GPUI has painted the new text.
        if std::mem::take(&mut self.completion.menu.as_mut()?.needs_layout) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let (menu, ed) = self.active_menu()?;
        let caret = ed.caret_bounds(menu.head)?;
        let first = menu.selected.saturating_sub(5);
        let rows = menu.items.iter().enumerate().skip(first).take(6);
        let above = caret.bottom() + px(160.) > window.viewport_size().height;
        Some(deferred(
            anchored()
                .anchor(if above {
                    gpui::Corner::BottomLeft
                } else {
                    gpui::Corner::TopLeft
                })
                .position(if above {
                    caret.origin
                } else {
                    caret.bottom_left()
                })
                .snap_to_window_with_margin(px(6.))
                .child(
                    div()
                        .debug_selector(|| "image-completions".into())
                        .bg(theme.bar_bg)
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .shadow_md()
                        .p_1()
                        .children(rows.map(|(i, name)| {
                            div()
                                .w(px(280.))
                                .h(px(24.))
                                .line_height(px(24.))
                                .text_sm()
                                .px_2()
                                .truncate()
                                .text_color(if name.ends_with('/') {
                                    theme.link
                                } else {
                                    theme.fg
                                })
                                .when(i == menu.selected, |d| d.bg(theme.selection).rounded_sm())
                                .child(name.clone())
                        })),
                ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    #[test]
    fn image_completion_context_and_undo() {
        let mut b = Buffer::new(String::new());
        for invalid in [
            "[a](",
            "![a](x) [b](",
            "![a](https://",
            "![a](/",
            "![a](x)",
            r"\![a](",
            "![a](\nx",
        ] {
            b.type_text(invalid);
            assert_eq!(destination(&b), None, "{invalid}");
            b = Buffer::new(String::new());
        }
        b.type_text("one\n🦀 ![á]");
        b.type_text("(");
        assert_eq!(destination(&b), Some(""));
        b.type_text("../img/F");
        assert_eq!(destination(&b), Some("../img/F"));
        accept(&mut b, "F oto#(1)%.png");
        assert_eq!(b.text, "one\n🦀 ![á](../img/F%20oto%23%281%29%25.png)");
        b.history(false);
        assert_eq!(b.text, "one\n🦀 ![á](../img/F)");
        b.anchor = 0;
        assert_eq!(destination(&b), None);
    }

    #[test]
    fn image_completion_local_entries() {
        let dir = TempDir::new("images");
        std::fs::create_dir(dir.join("My art")).unwrap();
        for name in [
            "My art/Été.PNG",
            "my.jpeg",
            "a.svg",
            "note.md",
            ".hidden.gif",
        ] {
            std::fs::write(dir.join(name), []).unwrap();
        }
        assert_eq!(suggestions(&dir, ""), ["My art/", "a.svg", "my.jpeg"]);
        assert_eq!(suggestions(&dir, "my"), ["My art/", "my.jpeg"]);
        assert_eq!(suggestions(&dir, "."), [".hidden.gif"]);
        assert_eq!(suggestions(&dir, "My%20art/é"), ["Été.PNG"]);
        assert!(suggestions(&dir, "missing/").is_empty());
    }
}
