use super::*;
use gpui::AppContext;

impl Tab {
    pub(super) fn ensure_editor(&mut self) -> bool {
        if self.editor.is_none() {
            match std::fs::read_to_string(&self.path) {
                Ok(text) => {
                    let mut ed = Editor::new(text);
                    ed.buffer.stale = modified(&self.path) != self.mtime;
                    ed.source = false;
                    self.editor = Some(Box::new(ed));
                }
                Err(err) => {
                    self.warning = Some(format!("Cannot edit file: {err}").into());
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn editing(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.source)
    }
    pub(super) fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.buffer.dirty())
    }
    pub(super) fn preview(&mut self) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        ed.source = false;
        ed.buffer.virtual_line = None;
        if ed.live.take().is_some() && self.rows.is_empty() {
            self.list.reset(0);
        }
        if std::mem::take(&mut ed.buffer.stale) {
            let doc = markdown::parse_editor(&ed.buffer.text);
            self.replace(Ok((doc, self.mtime)));
        }
    }
}

impl Viewer {
    pub(super) fn new_file(&mut self, cx: &mut Context<Self>) {
        let mut tab = Tab::new(PathBuf::new(), Ok((markdown::parse(""), None)));
        tab.title = "Untitled.md".into();
        tab.editor = Some(Box::new(Editor::new(String::new())));
        tab.activate(0, false);
        self.tabs.push(tab);
        self.menu = None;
        cx.notify();
    }

    pub(super) fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        self.menu = None;
        self.selecting = None;
        self.thumb_drag = None;
        tab.selection = None;
        tab.motion.stop();
        tab.scroll_rest = 0.;
        if tab.editing() {
            tab.show_preview();
        } else if tab.live().is_some() {
            tab.preview();
            let ed = tab.editor.as_mut().unwrap();
            ed.source = true;
            ed.reveal = true;
        } else if tab.ensure_editor() {
            tab.show_source();
        }
        cx.notify();
    }

    pub(super) fn save(&mut self, as_new: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id;
        if !as_new && !tab.path.as_os_str().is_empty() {
            if tab.dirty() {
                self.write_tab(id, None, cx);
            }
            return;
        }
        let dir = self
            .open_dialog_directory()
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&dir, Some(&tab.title));
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(path))) => this.write_tab(id, Some(path), cx),
                Ok(Ok(None)) => {}
                _ => {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == id) {
                        tab.warning = Some("Could not open the save dialog".into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn write_tab(&mut self, id: u64, new: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let path = new.as_ref().unwrap_or(&tab.path);
        let result = (|| {
            if tab.editor.is_none() {
                tab.editor = Some(Box::new(Editor::new(std::fs::read_to_string(&tab.path)?)));
                tab.editor.as_mut().unwrap().source = false;
            }
            tab.editor
                .as_mut()
                .unwrap()
                .buffer
                .save(path, new.is_some())
        })();
        match result {
            Err(e) => tab.warning = Some(format!("Save failed: {e}").into()),
            Ok(()) => {
                tab.warning = None;
                tab.confirm_close = false;
                tab.mtime = modified(path);
                if let Some(path) = new {
                    tab.path = normalize(&path);
                    tab.title = tab_title(&tab.path).into();
                    tab.base_dir = Arc::from(tab.path.parent().unwrap_or(Path::new(".")));
                    let ed = tab.editor.as_mut().unwrap();
                    ed.buffer.stale = true;
                    if !ed.source && ed.live.is_none() {
                        tab.preview();
                    }
                    self.last_open_dir = parent_dir(&tab.path);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(ix) = self.tabs.position(Tab::dirty) {
            self.close_tab(ix, cx);
            false
        } else {
            true
        }
    }

    pub(super) fn toolbar(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .w_full()
            .h(px(TAB_BAR_HEIGHT))
            .bg(theme.bar_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(self.render_tab_bar(&theme, cx))
            .when_some(self.tabs.active(), |bar, tab| {
                let source = tab.editing();
                bar.child(
                    div()
                        .id("mode-switch")
                        .debug_selector(|| "mode-switch".into())
                        .flex_none()
                        .w(px(38.))
                        .h_full()
                        .border_l_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover))
                        .tooltip(move |_, cx| cx.new(|_| ModeHint(source)).into())
                        .child(mode_icon(source, theme))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                )
            })
    }

    pub(super) fn notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tabs.active().unwrap();
        let id = tab.id;
        let theme_text = tab
            .warning
            .clone()
            .unwrap_or_else(|| "Unsaved changes. Save or discard before closing.".into());
        div()
            .flex()
            .items_center()
            .px_3()
            .py_1()
            .gap_3()
            .text_sm()
            .child(div().flex_1().child(theme_text))
            .when(tab.confirm_close, |d| {
                d.child(
                    div()
                        .id("discard")
                        .cursor_pointer()
                        .child("Discard")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ix) = this.tabs.position(|t| t.id == id) {
                                this.tabs.close(ix);
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                div()
                    .id("cancel-close")
                    .cursor_pointer()
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(t) = this.tabs.active_mut() {
                            t.confirm_close = false;
                            t.warning = None;
                            cx.notify();
                        }
                    })),
            )
    }
}

struct ModeHint(bool);

impl Render for ModeHint {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let target = if self.0 {
            "Show Preview"
        } else {
            "Show Source"
        };
        let key = if cfg!(target_os = "macos") {
            "⌘E"
        } else {
            "Ctrl+E"
        };
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.bar_bg)
            .text_color(theme.fg)
            .text_sm()
            .child(format!("{target}  {key}"))
    }
}

// Draw the destination mode at native resolution without loading an icon font.
fn mode_icon(source: bool, theme: Theme) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let p = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let mut path = gpui::PathBuilder::stroke(px(1.5));
            if source {
                // Preview window and magnifier.
                path.move_to(p(7., 14.));
                path.line_to(p(1.5, 14.));
                path.line_to(p(1.5, 2.5));
                path.line_to(p(16.5, 2.5));
                path.line_to(p(16.5, 8.));
                path.move_to(p(1.5, 5.5));
                path.line_to(p(16.5, 5.5));
                path.move_to(p(15., 11.5));
                path.cubic_bezier_to(p(8.5, 11.5), p(15., 7.2), p(8.5, 7.2));
                path.cubic_bezier_to(p(15., 11.5), p(8.5, 15.8), p(15., 15.8));
                path.move_to(p(14., 13.8));
                path.line_to(p(17., 16.8));
            } else {
                path.move_to(p(5.5, 4.5));
                path.line_to(p(1., 9.));
                path.line_to(p(5.5, 13.5));
                path.move_to(p(11., 2.));
                path.line_to(p(7., 16.));
                path.move_to(p(12.5, 4.5));
                path.line_to(p(17., 9.));
                path.line_to(p(12.5, 13.5));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, theme.fg);
            }
        },
    )
    .size(px(18.))
}
