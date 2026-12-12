use super::*;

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
        if ed.live.take().is_some() && self.rows.is_empty() {
            self.list.reset(0);
        }
        if std::mem::take(&mut ed.buffer.stale) {
            let doc = markdown::parse(&ed.buffer.text);
            self.replace(Ok((doc, self.mtime)));
        }
    }
}

impl Viewer {
    pub(super) fn new_file(&mut self, cx: &mut Context<Self>) {
        let mut tab = Tab::new(PathBuf::new(), Ok((markdown::parse(""), None)));
        tab.title = "Untitled.md".into();
        tab.editor = Some(Box::new(Editor::new(String::new())));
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
        let active = self.tabs.active();
        let button = |label: &'static str| {
            div()
                .id(label)
                .flex_none()
                .px_2()
                .py_1()
                .rounded_sm()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .h(px(TAB_BAR_HEIGHT))
            .bg(theme.bar_bg)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.render_tab_bar(&theme, cx)),
            )
            .child(button("New").on_click(cx.listener(|this, _, _, cx| this.new_file(cx))))
            .child(
                button("Open").on_click(|_, window, cx| window.dispatch_action(Box::new(Open), cx)),
            )
            .when_some(active, |d, tab| {
                d.child(
                    button(if tab.editing() { "Preview" } else { "Edit" })
                        .text_color(theme.link)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                )
                .child(
                    button(if tab.live().is_some() {
                        "Done"
                    } else {
                        "Live Preview"
                    })
                    .text_color(theme.link)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_live(cx))),
                )
                .child(
                    button("Save")
                        .when(!tab.dirty(), |d| d.text_color(theme.muted))
                        .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                )
                .child(
                    button("Save As").on_click(cx.listener(|this, _, _, cx| this.save(true, cx))),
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
