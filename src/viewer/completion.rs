//! Local image destinations in the active edit line.
use super::*;
use buffer::Buffer;

/// One directory snapshot, including a scan still in flight. Dropping the
/// session cancels delivery, even if the filesystem operation has started.
pub(super) struct Completion {
    _scan: gpui::Task<()>,
    tab: u64,
    start: usize,
    dir: PathBuf,
    head: usize,
    prefix: String,
    entries: Vec<Entry>,
    matches: Vec<usize>,
    selected: usize,
    needs_layout: bool,
}

struct Entry {
    name: String,
    lower: String,
}

impl Completion {
    fn filter(&mut self) {
        self.selected = 0;
        self.needs_layout = true;
        self.matches.clear();
        self.matches.extend(
            self.entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.matches(&self.prefix).then_some(i)),
        );
    }
}

impl Entry {
    fn matches(&self, prefix: &str) -> bool {
        self.lower.starts_with(prefix) && (!self.name.starts_with('.') || prefix.starts_with('.'))
    }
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
        || path.contains(['?', '#', ')', '(', ':', '"', '\\'])
        || path.starts_with('/')
    {
        return None;
    }
    Some(path)
}

fn split_path(path: &str) -> (PathBuf, String) {
    let (dir, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    (
        PathBuf::from(links::percent_decode(dir)),
        links::percent_decode(leaf).to_lowercase(),
    )
}

fn listing(dir: &Path) -> Vec<Entry> {
    let mut items = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(mut name) = entry.file_name().into_string() else {
            continue;
        };
        let lower = name.to_lowercase();
        let Ok(meta) = entry.file_type().and_then(|kind| {
            if kind.is_symlink() {
                entry.path().metadata().map(|m| m.file_type())
            } else {
                Ok(kind)
            }
        }) else {
            continue;
        };
        if meta.is_dir() {
            name.push('/');
        } else if !meta.is_file() {
            continue;
        }
        items.push(Entry { name, lower });
    }
    items.sort_by(|a, b| {
        b.name
            .ends_with('/')
            .cmp(&a.name.ends_with('/'))
            .then_with(|| a.lower.cmp(&b.lower))
    });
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
    // Replace the rest of the component too, preserving a title, closing
    // delimiter and any following path components.
    let tail = &b.text[b.head..];
    let len = tail
        .find(|c: char| {
            c.is_whitespace() || matches!(c, '?' | '#' | '/' | ')' | '(' | '"' | '\'' | '|')
        })
        .unwrap_or(tail.len());
    let mut end = b.head + len;
    if name.ends_with('/') && b.text[end..].starts_with('/') {
        end += 1;
    }
    b.edit(b.head - leaf.len()..end, &encoded);
}

impl Viewer {
    pub(super) fn dismiss_completion(&mut self, cx: &mut Context<Self>) {
        if self.completion.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn complete_image(&mut self, cx: &mut Context<Self>) {
        let old = self.completion.take();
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
        let Some(path) = destination(&ed.buffer) else {
            return;
        };
        let head = ed.buffer.head;
        let start = head - path.len();
        let (dir, prefix) = split_path(path);
        if dir.is_absolute() {
            return;
        }
        let dir = tab.base_dir.join(dir);
        if let Some(mut menu) = old.filter(|m| m.tab == tab.id && m.start == start && m.dir == dir)
        {
            menu.head = head;
            menu.prefix = prefix;
            menu.filter();
            self.completion = Some(menu);
            return;
        }
        // Include closing backticks after the caret when checking the
        // opening parenthesis in either view.
        let source = ed.buffer.text.clone();
        let folder = dir.clone();
        let tab = tab.id;
        let scan = cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move {
                    if markdown::is_code_at(&source, start - 1) {
                        return Vec::new();
                    }
                    listing(&folder)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(menu) = this.completion.as_mut() {
                    menu.entries = entries;
                    menu.filter();
                    cx.notify();
                }
            })
            .ok();
        });
        self.completion = Some(Box::new(Completion {
            _scan: scan,
            tab,
            start,
            dir,
            head,
            prefix,
            entries: vec![],
            matches: vec![],
            selected: 0,
            needs_layout: false,
        }));
    }

    fn active_menu(&self) -> Option<(&Completion, &Editor)> {
        let menu = self.completion.as_deref()?;
        let tab = self.tabs.active()?;
        let ed = tab.editor.as_deref()?;
        (tab.id == menu.tab
            && !menu.matches.is_empty()
            && ed.buffer.head == menu.head
            && (ed.source || ed.live.is_some())
            && destination(&ed.buffer).is_some())
        .then_some((menu, ed))
    }

    fn accept_completion(&mut self, name: &str, cx: &mut Context<Self>) {
        self.completion = None;
        if let Some(ed) = self.editor() {
            accept(&mut ed.buffer, name);
            self.reveal_caret();
            if name.ends_with('/') {
                self.complete_image(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn completion_key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if self.completion.is_none() {
            return false;
        }
        // Input and deletion refresh the prefix after the buffer changes.
        if !key.modifiers.control
            && !key.modifiers.platform
            && (key.key.chars().count() <= 1
                || matches!(key.key.as_str(), "space" | "backspace" | "delete"))
        {
            return false;
        }
        if key.modifiers != Default::default()
            || self
                .active_menu()
                .and_then(|(menu, ed)| ed.caret_bounds(menu.head))
                .is_none()
        {
            self.dismiss_completion(cx);
            return false;
        }
        let menu = self.completion.as_mut().unwrap();
        let count = menu.matches.len();
        match key.key.as_str() {
            "down" => menu.selected = (menu.selected + 1) % count,
            "up" => menu.selected = menu.selected.checked_sub(1).unwrap_or(count - 1),
            "tab" | "enter" => {
                let name = menu.entries[menu.matches[menu.selected]].name.clone();
                self.accept_completion(&name, cx);
                return true;
            }
            "escape" => {
                self.completion = None;
                if self.vim_enabled() {
                    cx.notify();
                    return false;
                }
            }
            _ => {
                self.completion = None;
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
        let session = self.completion.as_ref()?;
        if self.tabs.active().is_none_or(|tab| tab.id != session.tab) {
            self.completion = None;
            return None;
        }
        if self.panel.is_some()
            || self.menu.is_some()
            || self.tabs.active()?.confirm_close.is_some()
        {
            return None;
        }
        // The scan may finish before GPUI has painted the new text.
        if std::mem::take(&mut self.completion.as_mut()?.needs_layout) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let (menu, ed) = self.active_menu()?;
        let caret = ed.caret_bounds(menu.head)?;
        let selected = menu.selected;
        let first = selected.saturating_sub(5);
        let rows: Vec<(usize, String)> = menu
            .matches
            .iter()
            .map(|&i| menu.entries[i].name.clone())
            .enumerate()
            .skip(first)
            .take(6)
            .collect();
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
                        .id("image-completions")
                        .debug_selector(|| "image-completions".into())
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .bg(theme.bar_bg)
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .shadow_md()
                        .p_1()
                        .children(rows.into_iter().map(|(i, name)| {
                            let chosen = name.clone();
                            div()
                                .id(("image-completion", i))
                                .debug_selector(move || format!("image-completion-{i}"))
                                .w(px(280.))
                                .h(px(24.))
                                .line_height(px(24.))
                                .text_sm()
                                .px_2()
                                .truncate()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_color(if name.ends_with('/') {
                                    theme.link
                                } else {
                                    theme.fg
                                })
                                .when(i == selected, |d| d.bg(theme.selection))
                                .when(i != selected, |d| d.hover(move |s| s.bg(theme.hover)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.accept_completion(&chosen, cx);
                                    }),
                                )
                                .child(name)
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
    fn image_completion_replaces_a_directory_component() {
        let mut b = Buffer::new("![x](../ołd/photo.jpg)".into());
        b.goto("![x](../o".len(), false);
        accept(&mut b, "other/");
        assert_eq!(b.text, "![x](../other/photo.jpg)");
        assert_eq!(b.head, "![x](../other/".len());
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
        let suggestions = |base: &Path, path: &str| {
            let (folder, prefix) = split_path(path);
            listing(&base.join(folder))
                .into_iter()
                .filter(|e| e.matches(&prefix))
                .map(|e| e.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            suggestions(&dir, ""),
            ["My art/", "a.svg", "my.jpeg", "note.md"]
        );
        assert_eq!(suggestions(&dir, "my"), ["My art/", "my.jpeg"]);
        assert_eq!(suggestions(&dir, "."), [".hidden.gif"]);
        assert_eq!(suggestions(&dir, "My%20art/é"), ["Été.PNG"]);
        assert!(suggestions(&dir, "missing/").is_empty());
    }
}
