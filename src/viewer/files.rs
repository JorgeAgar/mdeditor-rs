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

    pub(super) fn sync_stale(&mut self) -> bool {
        if self.live().is_none() && self.editor.as_ref().is_some_and(|e| e.buffer.stale) {
            self.mtime = modified(&self.path);
            self.preview();
            return true;
        }
        false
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
        if ed.source {
            ed.vim.escape(&mut ed.buffer);
        }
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
        self.dismiss_completion(cx);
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
            tab.editor.as_mut().unwrap().enter_from_live();
        } else if tab.ensure_editor() {
            tab.show_source();
        }
        cx.notify();
    }

    pub(super) fn save(&mut self, as_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id;
        if !as_new && !tab.path.as_os_str().is_empty() {
            if tab.dirty() {
                self.write_tab(id, None, window, cx);
            }
            return;
        }
        let dir = self
            .open_dialog_directory()
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&dir, Some(&tab.title));
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(path))) => this.write_tab(id, Some(path), window, cx),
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

    fn write_tab(
        &mut self,
        id: u64,
        new: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                if tab.confirm_close.is_some() {
                    self.finish_close(id, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn finish_close(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, request)) = self
            .tabs
            .iter()
            .enumerate()
            .find(|(_, tab)| tab.id == id)
            .and_then(|(ix, tab)| Some((ix, tab.confirm_close?)))
        else {
            return;
        };
        self.remove_tab(ix, cx);
        if request == CloseRequest::Tab || !self.may_close(request, cx) {
            return;
        }
        if request == CloseRequest::Quit {
            cx.quit();
        } else {
            window.remove_window();
        }
    }

    pub(super) fn may_close(&mut self, request: CloseRequest, cx: &mut Context<Self>) -> bool {
        if let Some(ix) = self.tabs.position(Tab::dirty) {
            self.tabs.activate(ix);
            self.tabs.active_mut().unwrap().confirm_close = Some(request);
            cx.notify();
            false
        } else {
            true
        }
    }

    pub(super) fn toolbar(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scale = window.scale_factor();
        div()
            .flex()
            .flex_none()
            .w_full()
            .h(px(TAB_BAR_HEIGHT))
            .bg(theme.bar_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(self.render_tab_bar(&theme, cx))
            .when(
                !self.tabs.is_empty() && window.viewport_size().width >= px(460.),
                |bar| {
                    bar.child(
                        div()
                            .id("export-pdf")
                            .debug_selector(|| "export-pdf".into())
                            .flex_none()
                            .h_full()
                            .w(px(38.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .tooltip(move |_, cx| {
                                cx.new(|_| ToolbarHint(theme, "Export to PDF".into()))
                                    .into()
                            })
                            .child(toolbar_icon(toolbar_icon_image(
                                ToolbarIcon::ExportPdf,
                                theme,
                                scale,
                                cx,
                            )))
                            .on_click(cx.listener(|this, _, _, cx| this.export_pdf(cx))),
                    )
                },
            )
            .when(self.vim_enabled() && !self.tabs.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex()
                        .items_center()
                        .px_2()
                        .text_xs()
                        .text_color(theme.link)
                        .child(
                            self.vim_state()
                                .map_or_else(|| "NORMAL".into(), vim::State::label),
                        ),
                )
            })
            .when(
                self.tabs.is_empty() || window.viewport_size().width >= px(320.),
                |bar| {
                    bar.child(
                        div()
                            .id("settings-button")
                            .debug_selector(|| "settings-button".into())
                            .flex_none()
                            .w(px(38.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .text_size(px(20.))
                            .child("⚙")
                            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                    )
                },
            )
            .when_some(self.tabs.active(), |bar, tab| {
                let key = self.prefs.hint("e");
                let (kind, target) = if tab.editing() {
                    (ToolbarIcon::Preview, "Show Preview")
                } else {
                    (ToolbarIcon::Source, "Show Source")
                };
                let icon = toolbar_icon_image(kind, theme, scale, cx);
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
                        .tooltip(move |_, cx| {
                            cx.new(|_| ToolbarHint(theme, format!("{target}  {key}")))
                                .into()
                        })
                        .child(toolbar_icon(icon))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                )
            })
    }

    pub(super) fn notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_text = if self.open_error {
            "Could not open the file dialog".into()
        } else {
            self.tabs
                .active()
                .and_then(|tab| tab.warning.clone())
                .unwrap_or_default()
        };
        div()
            .when(self.open_error, |d| {
                d.debug_selector(|| "open-error".into())
            })
            .flex()
            .items_center()
            .px_3()
            .py_1()
            .gap_3()
            .text_sm()
            .child(div().flex_1().child(theme_text))
            .child(
                div()
                    .id("dismiss-warning")
                    .cursor_pointer()
                    .child("Dismiss")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.open_error {
                            this.open_error = false;
                        } else if let Some(t) = this.tabs.active_mut() {
                            t.warning = None;
                        }
                        cx.notify();
                    })),
            )
    }

    pub(super) fn confirm_close_dialog(
        &self,
        tab: &Tab,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = tab.id;
        let title = tab.title.clone();
        let warning = tab.warning.clone();
        div()
            .id("confirm-close-backdrop")
            .absolute()
            .inset_0()
            .size_full()
            .occlude()
            .bg(gpui::rgba(0x10152070))
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(t) = this.tabs.active_mut() {
                        t.confirm_close = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("confirm-close-dialog")
                    .debug_selector(|| "confirm-close-dialog".into())
                    .flex()
                    .flex_col()
                    .w(px(400.))
                    .max_w_full()
                    .rounded_xl()
                    .shadow_lg()
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(14.))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .px_5()
                            .pt_4()
                            .pb_2()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Unsaved changes"),
                    )
                    .child(
                        div()
                            .px_5()
                            .pb_4()
                            .text_color(theme.muted)
                            .child(format!("Save changes to \"{title}\" before closing?")),
                    )
                    .when_some(warning, |d, msg| {
                        d.child(
                            div()
                                .px_5()
                                .pb_3()
                                .text_sm()
                                .text_color(theme.caution)
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .border_t_1()
                            .border_color(theme.border)
                            .py_3()
                            .px_5()
                            .child(
                                div()
                                    .id("cancel-close")
                                    .debug_selector(|| "cancel-close".into())
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(theme.code_bg)
                                    .text_color(theme.fg)
                                    .hover(move |s| s.bg(theme.hover))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(t) = this.tabs.active_mut() {
                                            t.confirm_close = None;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .id("discard")
                                    .debug_selector(|| "discard".into())
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(theme.caution.opacity(0.16))
                                    .text_color(theme.caution)
                                    .hover(move |s| s.bg(theme.caution.opacity(0.26)))
                                    .child("Discard")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.finish_close(id, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("save-close")
                                    .debug_selector(|| "save-close".into())
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(theme.selection)
                                    .text_color(theme.link)
                                    .hover(move |s| s.bg(theme.hover))
                                    .child("Save")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save(false, window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

fn hint_box(theme: Theme) -> gpui::Div {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.bar_bg)
        .text_color(theme.fg)
}

struct TabPathHint {
    viewer: gpui::WeakEntity<Viewer>,
    id: u64,
    ready: bool,
}

pub(super) fn tab_path_hint(
    viewer: gpui::WeakEntity<Viewer>,
    id: u64,
    cx: &mut App,
) -> gpui::AnyView {
    cx.new(|cx: &mut Context<TabPathHint>| {
        // GPUI already waited 500 ms before requesting this tooltip.
        cx.spawn(async move |hint, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            hint.update(cx, |hint, cx| {
                hint.ready = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        TabPathHint {
            viewer,
            id,
            ready: false,
        }
    })
    .into()
}

impl Render for TabPathHint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.ready {
            return div();
        }
        let Some(viewer) = self.viewer.upgrade() else {
            return div();
        };
        let viewer = viewer.read(cx);
        let Some(tab) = viewer.tabs.iter().find(|tab| tab.id == self.id) else {
            return div();
        };
        let theme = viewer.current_theme(window.appearance());
        hint_box(theme)
            .debug_selector(|| "tab-path".into())
            .max_w(window.viewport_size().width - px(16.))
            .text_xs()
            .child(tab.path.display().to_string())
    }
}

struct ToolbarHint(Theme, String);

impl Render for ToolbarHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        hint_box(self.0).text_sm().child(self.1.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ToolbarIcon {
    Preview,
    Source,
    ExportPdf,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ToolbarIconKey {
    kind: ToolbarIcon,
    dark: bool,
    scale: u32,
}

#[derive(Default)]
struct ToolbarIconCache(Vec<(ToolbarIconKey, Arc<gpui::RenderImage>)>);

impl gpui::Global for ToolbarIconCache {}

// Rasterize the 18x18 toolbar icon at native resolution into a tiny cached
// RenderImage rather than calling `window.paint_path`, which would trigger
// full-window 4x MSAA path intermediate GPU textures (~80 MiB on HiDPI).
fn toolbar_icon_image(
    kind: ToolbarIcon,
    theme: Theme,
    scale_factor: f32,
    cx: &mut App,
) -> Option<Arc<gpui::RenderImage>> {
    let key = ToolbarIconKey {
        kind,
        dark: theme.dark,
        scale: (scale_factor * 100.).round() as u32,
    };
    if let Some((_, image)) = cx
        .default_global::<ToolbarIconCache>()
        .0
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Some(Arc::clone(image));
    }
    let image = rasterize_toolbar_icon(kind, theme.fg, scale_factor)?;
    let evicted = {
        let cache = cx.default_global::<ToolbarIconCache>();
        cache.0.push((key, Arc::clone(&image)));
        const MAX_CACHED_ICONS: usize = 8;
        if cache.0.len() > MAX_CACHED_ICONS {
            Some(cache.0.remove(0).1)
        } else {
            None
        }
    };
    if let Some(old) = evicted {
        cx.drop_image(old, None);
    }
    Some(image)
}

fn rasterize_toolbar_icon(
    kind: ToolbarIcon,
    fg: gpui::Hsla,
    scale_factor: f32,
) -> Option<Arc<gpui::RenderImage>> {
    use resvg::tiny_skia::{
        Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
    };
    let scale = scale_factor.max(1.);
    let side = (18. * scale).ceil() as u32;
    let mut pixmap = Pixmap::new(side, side)?;
    let mut pb = PathBuilder::new();
    match kind {
        ToolbarIcon::ExportPdf => {
            pb.move_to(3., 16.5);
            pb.line_to(3., 1.5);
            pb.line_to(10.5, 1.5);
            pb.line_to(15., 6.);
            pb.line_to(15., 16.5);
            pb.close();
            pb.move_to(10.5, 1.5);
            pb.line_to(10.5, 6.);
            pb.line_to(15., 6.);
            pb.move_to(9., 7.5);
            pb.line_to(9., 13.5);
            pb.move_to(6., 10.5);
            pb.line_to(9., 13.5);
            pb.line_to(12., 10.5);
        }
        ToolbarIcon::Preview => {
            // Preview window and magnifier.
            pb.move_to(7., 14.);
            pb.line_to(1.5, 14.);
            pb.line_to(1.5, 2.5);
            pb.line_to(16.5, 2.5);
            pb.line_to(16.5, 8.);
            pb.move_to(1.5, 5.5);
            pb.line_to(16.5, 5.5);
            pb.move_to(15., 11.5);
            pb.cubic_to(15., 7.2, 8.5, 7.2, 8.5, 11.5);
            pb.cubic_to(8.5, 15.8, 15., 15.8, 15., 11.5);
            pb.move_to(14., 13.8);
            pb.line_to(17., 16.8);
        }
        ToolbarIcon::Source => {
            pb.move_to(5.5, 4.5);
            pb.line_to(1., 9.);
            pb.line_to(5.5, 13.5);
            pb.move_to(11., 2.);
            pb.line_to(7., 16.);
            pb.move_to(12.5, 4.5);
            pb.line_to(17., 9.);
            pb.line_to(12.5, 13.5);
        }
    }
    let path = pb.finish()?;
    let c = gpui::Rgba::from(fg);
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color(Color::from_rgba(c.r, c.g, c.b, c.a)?);
    let stroke = Stroke {
        width: 1.5,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        Transform::from_scale(scale, scale),
        None,
    );
    // tiny-skia produces premultiplied RGBA; GPUI expects straight BGRA.
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for ch in &mut px[..3] {
                *ch = ((*ch as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let buffer = image::RgbaImage::from_raw(side, side, data)?;
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
        buffer,
    )])))
}

fn toolbar_icon(icon: Option<Arc<gpui::RenderImage>>) -> impl IntoElement {
    div().size(px(18.)).when_some(icon, |d, img_data| {
        d.child(gpui::img(gpui::ImageSource::Render(img_data)).size(px(18.)))
    })
}

#[cfg(test)]
mod toolbar_icon_tests {
    use super::*;

    #[test]
    fn toolbar_icons_rasterize_non_empty_pixels_at_both_scales() {
        let fg = Theme::dark().fg;
        for kind in [
            ToolbarIcon::Preview,
            ToolbarIcon::Source,
            ToolbarIcon::ExportPdf,
        ] {
            for scale in [1.0, 2.0] {
                let image = rasterize_toolbar_icon(kind, fg, scale).expect("icon rasterizes");
                let expected_side = (18. * scale) as u32;
                let size = image.size(0);
                assert_eq!(size.width.0 as u32, expected_side);
                assert_eq!(size.height.0 as u32, expected_side);
                let bytes = image.as_bytes(0).expect("icon has pixels");
                let opaque = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|px| px[3] > 0)
                    .count();
                assert!(
                    opaque > 20,
                    "expected visible strokes for {kind:?} scale={scale}, got {opaque} px"
                );
            }
        }
    }
}
