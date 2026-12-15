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

    fn choose_image(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let id = tab.id;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            directory: self.open_dialog_directory(),
            prompt: Some("Insert image".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.active_mut().filter(|t| t.id == id) else {return};
                match result {
                    Ok(Ok(Some(paths))) => {
                        let Some(path) = paths.first() else {return};
                        if let Some(text) = image_markup(path, &tab.path) {
                            if this.insert_text(None, &text, cx).is_some() {return}
                            this.tabs.active_mut().unwrap().warning = Some("Place the caret in editable text (Insert mode in Vim).".into());
                        } else {
                            tab.warning = Some("Choose a PNG, JPEG, GIF, SVG, WebP or BMP image with a UTF-8 path.".into());
                        }
                    }
                    Ok(Ok(None)) => return,
                    _ => tab.warning = Some("Could not open the image dialog".into()),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    pub(super) fn toolbar(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tool = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .h_full()
                .px_2()
                .flex()
                .items_center()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .child(label)
        };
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
                        tool("insert-image", "Image")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_image(cx))),
                    )
                    .child(
                        tool("export-pdf", "PDF")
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
                let source = tab.editing();
                let icon = mode_icon_image(source, theme, scale, cx);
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
                            cx.new(|_| ModeHint(source, theme, key.clone())).into()
                        })
                        .child(mode_icon(icon))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                )
            })
    }

    pub(super) fn notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tabs.active().unwrap();
        let theme_text = tab.warning.clone().unwrap_or_default();
        div()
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
                        if let Some(t) = this.tabs.active_mut() {
                            t.warning = None;
                            cx.notify();
                        }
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

struct ModeHint(bool, Theme, String);

impl Render for ModeHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.1;
        let target = if self.0 {
            "Show Preview"
        } else {
            "Show Source"
        };
        let key = &self.2;
        hint_box(theme).text_sm().child(format!("{target}  {key}"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ModeIconKey {
    source: bool,
    dark: bool,
    scale: u32,
}

#[derive(Default)]
struct ModeIconCache(Vec<(ModeIconKey, Arc<gpui::RenderImage>)>);

impl gpui::Global for ModeIconCache {}

// Rasterize the 18x18 mode icon at native resolution into a tiny cached
// RenderImage rather than calling `window.paint_path`, which would trigger
// full-window 4x MSAA path intermediate GPU textures (~80 MiB on HiDPI).
fn mode_icon_image(
    source: bool,
    theme: Theme,
    scale_factor: f32,
    cx: &mut App,
) -> Option<Arc<gpui::RenderImage>> {
    let key = ModeIconKey {
        source,
        dark: theme.dark,
        scale: (scale_factor * 100.).round() as u32,
    };
    if let Some((_, image)) = cx
        .default_global::<ModeIconCache>()
        .0
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Some(Arc::clone(image));
    }
    let image = rasterize_mode_icon(source, theme.fg, scale_factor)?;
    let evicted = {
        let cache = cx.default_global::<ModeIconCache>();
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

fn rasterize_mode_icon(
    source: bool,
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
    if source {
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
    } else {
        pb.move_to(5.5, 4.5);
        pb.line_to(1., 9.);
        pb.line_to(5.5, 13.5);
        pb.move_to(11., 2.);
        pb.line_to(7., 16.);
        pb.move_to(12.5, 4.5);
        pb.line_to(17., 9.);
        pb.line_to(12.5, 13.5);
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

fn mode_icon(icon: Option<Arc<gpui::RenderImage>>) -> impl IntoElement {
    div().size(px(18.)).when_some(icon, |d, img_data| {
        d.child(gpui::img(gpui::ImageSource::Render(img_data)).size(px(18.)))
    })
}

#[cfg(test)]
mod mode_icon_tests {
    use super::*;

    #[test]
    fn mode_icons_rasterize_non_empty_pixels_for_both_modes_and_scales() {
        let fg = Theme::dark().fg;
        for source in [false, true] {
            for scale in [1.0, 2.0] {
                let image = rasterize_mode_icon(source, fg, scale).expect("icon rasterizes");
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
                    "expected visible strokes for source={source} scale={scale}, got {opaque} px"
                );
            }
        }
    }
}

fn image_markup(path: &Path, document: &Path) -> Option<String> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" => {}
        _ => return None,
    }
    let relative = parent_dir(document)
        .and_then(|base| path.strip_prefix(base).ok())
        .unwrap_or(path);
    let mut url = String::new();
    for b in relative.to_str()?.bytes() {
        match b {
            #[cfg(windows)]
            b'\\' => url.push('/'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b':' => {
                url.push(b as char)
            }
            _ => {
                use std::fmt::Write;
                write!(url, "%{b:02X}").unwrap();
            }
        }
    }
    Some(format!("![]({url})"))
}

#[test]
fn picked_images_round_trip_as_markdown() {
    let file = Path::new("/docs/nota.md");
    let path = Path::new("/docs/img/ñ (1)#?%.PNG");
    let text = image_markup(path, file).unwrap();
    assert_eq!(text, "![](img/%C3%B1%20%281%29%23%3F%25.PNG)");
    let doc = markdown::parse(&text);
    let Block::Images(images) = &doc.blocks[0] else {
        panic!()
    };
    assert_eq!(
        file.parent()
            .unwrap()
            .join(links::percent_decode(&images[0].url)),
        path
    );
    assert_eq!(
        image_markup(Path::new("/else/a.jpg"), file).unwrap(),
        "![](/else/a.jpg)"
    );
    assert_eq!(
        image_markup(Path::new("/docs/a.gif"), Path::new("")).unwrap(),
        "![](/docs/a.gif)"
    );
    assert!(image_markup(file, file).is_none());
}

#[cfg(all(test, windows))]
#[test]
fn picked_windows_images_use_forward_slashes() {
    assert_eq!(
        image_markup(
            Path::new(r"C:\docs\img\file.png"),
            Path::new(r"C:\docs\note.md")
        )
        .unwrap(),
        "![](img/file.png)"
    );
}
