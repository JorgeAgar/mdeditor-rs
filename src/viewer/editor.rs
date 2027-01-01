//! Source editing. Shape only visible lines and keep their layouts for hit testing.
use super::buffer::Buffer;
use super::*;
use gpui::{
    ElementInputHandler, EntityInputHandler, KeyDownEvent, ShapedLine, TextRun, UTF16Selection,
    fill, size,
};
use std::ops::Range;

const HEIGHT: f32 = 24.;
const PAD: f32 = 16.;

fn gutter_label(row: usize, caret: usize, theme: Theme, body: TextRun) -> (String, TextRun) {
    vim::gutter_label(row, caret, theme, body.font)
}

#[test]
fn vim_gutter_styles_the_number_independently_of_the_source_line() {
    for theme in [Theme::dark(), Theme::light()] {
        let heading = TextRun {
            len: 15,
            font: gpui::font("monospace"),
            color: theme.link,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        for (row, expected, color) in [
            (99, "100", theme.accent),
            (100, "1", theme.muted),
            (0, "99", theme.muted),
        ] {
            let (label, style) = gutter_label(row, 99, theme, heading.clone());
            assert_eq!(label, expected);
            assert_eq!(style.len, expected.len());
            assert_eq!(style.color, color);
        }
    }
}

pub(super) struct Editor {
    pub buffer: Buffer,
    pub vim: vim::State,
    pub source: bool,
    pub live: Option<live::Live>,
    pub(super) last_preview: Option<ListOffset>,
    pub(super) resume_preview: Option<ListOffset>,
    pub(super) pending: Option<(usize, f32)>,
    zoom: f32,
    entry_y: Option<Pixels>,
    bounds: Bounds<Pixels>,
    synced_height: f32,
    max_scroll_y: Pixels,
    scroll: Point<Pixels>,
    pub(super) reveal: bool,
    visible: Vec<(usize, Point<Pixels>, ShapedLine)>,
}

impl Editor {
    pub(super) fn caret_bounds(&self, at: usize) -> Option<Bounds<Pixels>> {
        if let Some(live) = &self.live {
            return live.caret_bounds(at);
        }
        let (start, origin, line) = self
            .visible
            .iter()
            .find(|(i, _, l)| (*i..=*i + l.text.len()).contains(&at))?;
        Some(Bounds::new(
            point(origin.x + line.x_for_index(at - start), origin.y),
            size(px(1.), px(self.line_height())),
        ))
    }

    pub fn new(text: String) -> Self {
        Self {
            buffer: Buffer::new(text),
            vim: Default::default(),
            source: true,
            live: None,
            last_preview: None,
            resume_preview: None,
            pending: None,
            zoom: 1.,
            entry_y: None,
            bounds: Bounds::default(),
            synced_height: 0.,
            max_scroll_y: px(0.),
            scroll: Default::default(),
            reveal: true,
            visible: vec![],
        }
    }

    pub(super) fn line_height(&self) -> f32 {
        HEIGHT * self.zoom
    }

    fn set_zoom(&mut self, zoom: f32) {
        if self.zoom != zoom {
            let ratio = zoom / self.zoom;
            self.scroll *= ratio;
            self.entry_y = self.entry_y.map(|y| y * ratio);
            self.zoom = zoom;
        }
    }

    pub(super) fn same_preview(&self, top: ListOffset) -> bool {
        self.last_preview.is_some_and(|last| {
            last.item_ix == top.item_ix && last.offset_in_item == top.offset_in_item
        })
    }

    pub(super) fn same_resume(&self, top: ListOffset) -> bool {
        self.resume_preview.is_some_and(|last| {
            last.item_ix == top.item_ix && last.offset_in_item == top.offset_in_item
        })
    }

    pub(super) fn enter(&mut self, top: ListOffset, line: f32) {
        self.source = true;
        self.last_preview = Some(top);
        self.resume_preview = None;
        self.entry_y = None;
        self.reveal = false;
        self.scroll = point(px(0.), px(line * self.line_height()));
        let ix = (line as usize).min(self.buffer.lines.len() - 1);
        self.buffer.goto(self.buffer.lines[ix], false);
    }

    pub(super) fn enter_from_live(&mut self) {
        self.source = true;
        self.last_preview = None;
        self.resume_preview = None;
        self.entry_y = None;
        self.reveal = true;
    }

    pub(super) fn anchor(&mut self) -> Option<f32> {
        if !self.buffer.stale && self.entry_y == Some(self.scroll.y) {
            return None;
        }
        self.entry_y = Some(self.scroll.y);
        Some(
            if self.scroll.y > px(0.) && self.scroll.y >= self.max_scroll_y {
                f32::INFINITY
            } else {
                f32::from(self.scroll.y) / self.line_height()
            },
        )
    }

    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub(super) fn extent(&self) -> (f32, f32, f32) {
        let line = self.line_height();
        let content = line * self.buffer.lines.len() as f32 + PAD * 2.;
        (f32::from(self.scroll.y), content, line)
    }

    fn clamp_scroll_y(&mut self, viewport: Pixels) {
        let height = px(self.line_height());
        let room = (viewport - px(PAD * 2.)).max(height);
        if self.reveal {
            let caret = self.buffer.row(self.buffer.head);
            let y = height * caret as f32;
            self.scroll.y = self.scroll.y.min(y).max(y + height - room);
        }
        self.max_scroll_y = (height * self.buffer.lines.len() as f32 - room).max(px(0.));
        self.scroll.y = self.scroll.y.min(self.max_scroll_y).max(px(0.));
    }

    pub(super) fn sync_viewport(&mut self, zoom: f32, viewport: f32) {
        self.set_zoom(zoom);
        self.synced_height = viewport;
        if viewport > 0. {
            self.clamp_scroll_y(px(viewport));
        }
    }

    pub(super) fn scroll_to(&mut self, y: f32) {
        self.scroll.y = px(y).clamp(px(0.), self.max_scroll_y);
        self.reveal = false;
    }

    pub(super) fn scroll_to_end(&mut self) {
        self.scroll.y = self.max_scroll_y;
        self.reveal = false;
    }

    // Source lines have fixed height, so both edges are always known.
    pub(super) fn room(&self) -> Room {
        Room {
            up: f32::from(self.scroll.y),
            down: f32::from((self.max_scroll_y - self.scroll.y).max(px(0.))),
            top: true,
            bottom: true,
        }
    }

    pub(super) fn scroll_by(&mut self, dy: f32) {
        self.scroll.y += px(dy);
        self.reveal = false;
    }

    pub(super) fn scroll_horizontal(&mut self, dx: Pixels) {
        self.scroll.x = (self.scroll.x - dx).max(px(0.));
        self.reveal = false;
    }

    pub(super) fn select_at(&mut self, at: usize, e: &MouseDownEvent) {
        let b = &mut self.buffer;
        if e.click_count >= 2 {
            if b.virtual_line.is_some() {
                b.goto(at, false);
                return;
            }
            let line = if let Some(l) = self.live.as_ref().filter(|l| l.cell.is_some()) {
                l.range.clone()
            } else {
                let mut line = b.line(b.row(at));
                if let Some(l) = self
                    .live
                    .as_ref()
                    .filter(|l| l.code.is_some() || l.trailing)
                {
                    line = line.start.max(l.range.start)..line.end.min(l.range.end);
                }
                line
            };
            let range = if e.click_count == 2 {
                if self.live.as_ref().is_some_and(|l| l.cell.is_some()) {
                    let raw = &b.text[line.clone()];
                    let display =
                        super::inline::DisplayText::cell(raw, &markdown::edit_spans(raw), None);
                    let disp_at = display.display(at.min(line.end) - line.start);
                    let word = selection::word_at(&display.text, disp_at);
                    let start = display.source(word.start).min(raw.len());
                    let end = display.source_before_marker(word.end).min(raw.len());
                    let balanced =
                        super::table::Cell::balance_word_edit(raw, start..end.max(start));
                    line.start + balanced.start..line.start + balanced.end
                } else {
                    let word =
                        selection::word_at(&b.text[line.clone()], at.min(line.end) - line.start);
                    word.start + line.start..word.end + line.start
                }
            } else {
                line
            };
            b.goto(range.start, false);
            b.goto(range.end, true);
        } else {
            b.goto(at, e.modifiers.shift);
        }
    }

    fn hit(&self, p: Point<Pixels>) -> Option<usize> {
        if let Some(live) = &self.live {
            return live.hit(p);
        }
        let (start, origin, line) = self
            .visible
            .iter()
            .rev()
            .find(|(_, o, _)| o.y <= p.y)
            .or(self.visible.first())?;
        let at = start + line.closest_index_for_x(p.x - origin.x);
        self.buffer.text.is_char_boundary(at).then_some(at)
    }

    fn paint(
        &mut self,
        vim: bool,
        bounds: Bounds<Pixels>,
        theme: Theme,
        window: &mut Window,
        cx: &mut App,
    ) {
        let height_changed =
            (f32::from(self.bounds.size.height) - f32::from(bounds.size.height)).abs() > 0.5;
        self.bounds = bounds;
        if height_changed && (self.synced_height - f32::from(bounds.size.height)).abs() > 0.5 {
            window.request_animation_frame();
        }
        let height = px(self.line_height());
        let caret = self.buffer.row(self.buffer.head);
        let gutter = if vim {
            px(16. + 9. * self.zoom * (self.buffer.lines.len().ilog10() + 1).max(3) as f32)
        } else {
            px(0.)
        };
        let left = bounds.left() + px(PAD) + gutter;
        let width = (bounds.size.width - px(PAD * 2.) - gutter).max(px(10.));
        self.clamp_scroll_y(bounds.size.height);
        self.entry_y.get_or_insert(self.scroll.y);
        let b = &self.buffer;
        let first = (f32::from(self.scroll.y) / self.line_height()) as usize;
        let end =
            (first + (f32::from(bounds.size.height) / self.line_height()).ceil() as usize + 1)
                .min(b.lines.len());
        let font = window.text_style().font();
        self.visible.clear();
        for row in first..end {
            let range = b.line(row);
            let text = &b.text[range.clone()];
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: if text
                    .strip_prefix('\u{feff}')
                    .unwrap_or(text)
                    .starts_with('#')
                {
                    theme.link
                } else {
                    theme.fg
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                text.replace('\t', " ").into(),
                px(16. * self.zoom),
                std::slice::from_ref(&run),
                None,
            );
            if self.reveal && row == caret {
                let x = line.x_for_index(b.head - range.start);
                self.scroll.x = self.scroll.x.min(x).max(x - width).max(px(0.));
            }
            let y = bounds.top() + px(PAD) + height * row as f32 - self.scroll.y;
            if vim {
                let (label, style) = gutter_label(row, caret, theme, run);
                let number = window.text_system().shape_line(
                    label.into(),
                    px(14. * self.zoom),
                    &[style],
                    None,
                );
                let _ = number.paint(point(left - px(16.) - number.width, y), height, window, cx);
            }
            self.visible.push((range.start, point(left, y), line));
        }
        let max_width = self
            .visible
            .iter()
            .map(|(_, _, line)| line.width)
            .max()
            .unwrap_or_default();
        self.scroll.x = self.scroll.x.min((max_width - width).max(px(0.)));
        self.reveal = false;
        let mask = vim.then(|| gpui::ContentMask {
            bounds: Bounds::new(
                point(left, bounds.top()),
                size(width + px(PAD), bounds.size.height),
            ),
        });
        window.with_content_mask(mask, |window| {
            for (index, (start, origin, line)) in self.visible.iter_mut().enumerate() {
                let sel = self.vim.selection(b, first + index);
                origin.x -= self.scroll.x;
                let end = *start + line.text.len();
                let x = |at: usize| origin.x + line.x_for_index(at.clamp(*start, end) - *start);
                if sel.start <= end && sel.end > *start && !sel.is_empty() {
                    let right = if sel.end > end {
                        x(end) + px(8.)
                    } else {
                        x(sel.end)
                    };
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            point(x(sel.start), origin.y),
                            point(right, origin.y + height),
                        ),
                        theme.selection,
                    ));
                }
                if (*start..=end).contains(&b.head) && sel.is_empty() {
                    window.paint_quad(fill(
                        Bounds::new(point(x(b.head), origin.y), size(px(2.), height)),
                        theme.accent,
                    ));
                }
                let _ = line.paint(*origin, height, window, cx);
            }
        });
    }
}

impl Viewer {
    pub(super) fn editor(&mut self) -> Option<&mut Editor> {
        self.tabs
            .active_mut()?
            .editor
            .as_deref_mut()
            .filter(|e| e.source || e.live.is_some())
    }

    pub(super) fn reveal_caret(&mut self) {
        if let Some(tab) = self.tabs.active_mut()
            && let Some(ed) = tab.editor.as_mut()
        {
            tab.motion.stop();
            ed.reveal = true;
            tab.update_live();
        }
    }

    pub(super) fn source_view(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let vim = self.vim_enabled();
        div()
            .size_full()
            .overflow_hidden()
            .cursor(gpui::CursorStyle::IBeam)
            .font_family(self.fonts.mono.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.editor_drag = None;
                    let tab_id = this.tabs.active().map(|t| t.id);
                    if let Some(ed) = this.editor()
                        && let Some(at) = ed.hit(e.position)
                    {
                        ed.vim.cancel_transient(&ed.buffer);
                        ed.select_at(at, e);
                        ed.vim.reset_insert(&ed.buffer);
                        this.editor_drag = (e.click_count <= 1).then_some(tab_id).flatten();
                        this.share_primary(cx);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                let tab_id = this.tabs.active().map(|t| t.id);
                if e.dragging()
                    && this.thumb_drag.is_none()
                    && this.editor_drag.is_some()
                    && this.editor_drag == tab_id
                    && let Some(ed) = this.editor()
                    && let Some(at) = ed.hit(e.position)
                {
                    ed.buffer.goto(at, true);
                    this.live_drag_tab = tab_id;
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &view.read(cx).focus,
                            ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                        view.update(cx, |this, cx| {
                            let zoom = this.zoom_factor();
                            if let Some(ed) = this.editor() {
                                ed.set_zoom(zoom);
                                ed.paint(vim, bounds, theme, window, cx)
                            }
                        });
                    },
                )
                .size_full(),
            )
    }

    pub(super) fn source_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel.is_some() {
            window.prevent_default();
            self.settings_key(&e.keystroke, cx);
            return;
        }
        if self
            .tabs
            .active()
            .is_some_and(|t| t.confirm_close.is_some())
        {
            window.prevent_default();
            cx.stop_propagation();
            if e.keystroke.key == "escape" {
                self.tabs.active_mut().unwrap().confirm_close = None;
                cx.notify();
            }
            return;
        }
        if e.keystroke.key == "escape" && self.menu.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.find.is_some() {
            if self.find_key(&e.keystroke, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.completion_key(&e.keystroke, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.vim_key(&e.keystroke, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        self.editor_key(&e.keystroke.key, e.keystroke.modifiers, window, cx);
    }

    pub(super) fn editor_key(
        &mut self,
        key: &str,
        m: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if m.alt {
            return;
        }
        if (m.control || m.platform)
            && matches!(
                key,
                "x" | "v" | "z" | "y" | "b" | "i" | "k" | "a" | "backspace" | "delete"
            )
            || !(m.control || m.platform || m.alt)
                && matches!(
                    key,
                    "enter" | "tab" | "left" | "right" | "backspace" | "delete"
                )
        {
            self.begin_typing(cx);
        }
        if let Some(tab) = self.tabs.active_mut()
            && tab.grid_key(key, m.shift, m.control || m.platform, cx)
        {
            if m.shift || ((m.control || m.platform) && key == "a") {
                self.share_primary(cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(ed) = self.editor() else { return };
        if ed.live.is_some() && key == "escape" {
            let tab = self.tabs.active_mut().unwrap();
            tab.preview();
            let ed = tab.editor.as_mut().unwrap();
            ed.last_preview = None;
            ed.resume_preview = Some(tab.list.logical_scroll_top());
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let line_height = ed.line_height();
        let b = &mut ed.buffer;
        let cell = ed.live.as_ref().filter(|l| l.cell.is_some());
        if let Some(l) = cell {
            if !(m.control || m.platform)
                && matches!(key, "up" | "down")
                && let Some(at) = l.vertical(b, if key == "up" { -1 } else { 1 })
            {
                b.goto(at, m.shift);
                ed.vim.reset_insert(b);
                self.reveal_caret();
                if m.shift {
                    self.share_primary(cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if l.cell
                .unwrap()
                .key(b, l.range.clone(), key, m.shift, m.control || m.platform)
            {
                if matches!(
                    key,
                    "left" | "right" | "up" | "down" | "home" | "end" | "tab"
                ) || (key == "enter" && !m.shift)
                {
                    ed.vim.reset_insert(b);
                }
                self.reveal_caret();
                if m.shift
                    || ((m.control || m.platform) && key == "a")
                    || matches!(key, "tab" | "enter")
                {
                    self.share_primary(cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let code = ed.live.as_ref().and_then(|l| l.code.as_ref());
        let sel = b.selection();
        if m.control || m.platform {
            match key {
                "a" => {
                    b.goto(0, false);
                    b.goto(b.text.len(), true);
                }
                "b" => b.wrap("**", "**"),
                "i" => b.wrap("*", "*"),
                "k" => {
                    let end = sel.end;
                    b.wrap("[", "]()");
                    if !sel.is_empty() && b.text.get(end + 1..end + 4) == Some("]()") {
                        b.goto(end + 3, false);
                    }
                }
                "c" | "x" => {
                    if !sel.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            b.text[sel.clone()].into(),
                        ));
                        if key == "x" {
                            delete_range(b, ed.live.as_ref(), sel);
                        }
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|v| v.text()) {
                        b.edit(sel, &text);
                    }
                }
                "z" => b.history(m.shift),
                "y" => b.history(true),
                "left" | "right" => {
                    let back = key == "left";
                    let dest = if ed.live.is_some() {
                        self.tabs.active().unwrap().word_motion(back)
                    } else if back {
                        b.word_left()
                    } else {
                        b.word_right()
                    };
                    self.editor().unwrap().buffer.goto(dest, m.shift);
                }
                "home" => b.goto(0, m.shift),
                "end" => b.goto(b.text.len(), m.shift),
                "backspace" | "delete" => delete_key(b, ed.live.as_ref(), key, true),
                _ => return,
            }
        } else {
            let navigate = |b: &mut Buffer, at: usize, vertical| {
                let target = ed
                    .live
                    .as_ref()
                    .map_or(at, |l| l.skip_fence(b, at, vertical));
                b.goto(target, m.shift);
            };
            let page =
                ((f32::from(window.viewport_size().height) / line_height) as isize - 2).max(1);
            match key {
                "left" if !m.shift && !sel.is_empty() => b.goto(sel.start, false),
                "right" if !m.shift && !sel.is_empty() => b.goto(sel.end, false),
                "left" => navigate(b, b.previous(), false),
                "right" => navigate(b, b.next(), false),
                "up" | "down" if ed.source => {
                    b.move_vertical(if key == "up" { -1 } else { 1 }, m.shift)
                }
                "up" | "down" => {
                    let direction = if key == "up" { -1 } else { 1 };
                    let at = ed
                        .live
                        .as_ref()
                        .and_then(|l| l.vertical(b, direction))
                        .unwrap_or_else(|| b.vertical(direction));
                    navigate(b, at, true);
                }
                "pageup" | "pagedown" if ed.source => {
                    b.move_vertical(if key == "pageup" { -page } else { page }, m.shift)
                }
                "pageup" => b.goto(b.vertical(-page), m.shift),
                "pagedown" => b.goto(b.vertical(page), m.shift),
                "home" => {
                    if b.virtual_line.is_some() {
                        b.goto(b.head, false);
                    } else {
                        let line = b.line(b.row(b.head));
                        let raw = &b.text[line.clone()];
                        let quote = commands::quote_prefix(raw).len();
                        let first = if code.is_some() {
                            line.start
                        } else {
                            line.start
                                + quote
                                + commands::prefix(&raw[quote..]).map_or(0, |p| p.len)
                        };
                        b.goto(if b.head == first { line.start } else { first }, m.shift);
                    }
                }
                "end" => b.goto(b.line(b.row(b.head)).end, m.shift),
                "escape" => b.goto(b.head, false),
                "enter" | "tab" => {
                    let line = &b.text[b.line(b.row(sel.start))];
                    // Plain prose needs no Markdown context check.
                    let depth = if code.is_some() {
                        Some(0)
                    } else if line.starts_with([' ', '\t', '>']) || commands::prefix(line).is_some()
                    {
                        markdown::fence_depth(&b.text, sel.start)
                    } else {
                        None
                    };
                    if key == "tab" {
                        if (depth.is_some() || !b.indent_item(m.shift)) && !m.shift {
                            b.edit(sel, "    ");
                        }
                    } else if let Some(depth) = depth {
                        b.code_newline(m.shift, depth);
                    } else {
                        b.newline(m.shift);
                    }
                }
                "backspace" | "delete" => delete_key(b, ed.live.as_ref(), key, false),
                _ => return,
            }
        }
        let moved = matches!(
            key,
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
        );
        if moved && let Some(ed) = self.editor() {
            ed.vim.reset_insert(&ed.buffer);
        }
        self.reveal_caret();
        if (moved && m.shift) || ((m.control || m.platform) && key == "a") {
            self.share_primary(cx);
        }
        if matches!(key, "backspace" | "delete") {
            self.complete_image(cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn insert_text(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        allow_direct: bool,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if let Some(search) = &mut self.find {
            let b = &mut search.query;
            let range = r
                .map(|r| Buffer::bytes(&b.text, r.start)..Buffer::bytes(&b.text, r.end))
                .or_else(|| b.marked.take())
                .unwrap_or_else(|| b.selection());
            let text = text.lines().next().unwrap_or_default();
            let inserted = range.start..range.start + text.len();
            b.edit(range, text);
            self.refresh_find(cx);
            return Some(inserted);
        }
        if self.panel.is_some()
            || self
                .tabs
                .active()
                .is_some_and(|t| t.confirm_close.is_some())
            || self.vim_normal()
        {
            return None;
        }
        self.begin_typing(cx);
        let ed = self.editor()?;
        if ed.live.as_ref().is_some_and(|l| l.grid.is_some()) {
            return None;
        }
        let b = &mut ed.buffer;
        let direct = allow_direct && r.is_none() && b.marked.is_none();
        let range = r
            .map(|r| Buffer::bytes(&b.text, r.start)..Buffer::bytes(&b.text, r.end))
            .or_else(|| b.marked.take())
            .unwrap_or_else(|| b.selection());
        let start = range.start;
        let cell_range = ed
            .live
            .as_ref()
            .filter(|l| {
                l.cell.is_some() && range.start >= l.range.start && range.end <= l.range.end
            })
            .map(|l| l.range.clone());
        let inserted = if let Some(cell_range) = cell_range {
            let (encoded, pad_pipe) = table::cell_input(b, cell_range.start, &range, text);
            if pad_pipe {
                b.edit(range, &format!("{encoded} "));
                b.goto(start + encoded.len(), false);
            } else if direct && ed.vim.replacing() && encoded == text {
                b.edit(vim::overwrite(b, text, true), text);
            } else if direct && b.virtual_line.is_none() && encoded == text && !text.contains('\\')
            {
                b.type_text(text);
            } else {
                b.edit(range, &encoded);
            }
            start..start + encoded.len()
        } else if direct && ed.vim.replacing() {
            b.edit(vim::overwrite(b, text, true), text);
            b.head - text.len()..b.head
        } else if direct
            && b.virtual_line.is_none()
            && !ed.live.as_ref().is_some_and(|l| l.code.is_some())
        {
            b.type_text(text);
            b.head - text.len()..b.head
        } else {
            b.edit(range, text);
            b.head - text.len()..b.head
        };
        self.reveal_caret();
        cx.notify();
        Some(inserted)
    }
}

fn delete_key(b: &mut Buffer, live: Option<&super::live::Live>, key: &str, word: bool) {
    let sel = b.selection();
    let sel_empty = sel.is_empty();
    let code = live.and_then(|l| l.code.as_ref());
    let range = if !sel_empty {
        sel
    } else if word {
        let line = b.line(b.row(b.head));
        if key == "backspace" {
            let start = if b.head == line.start {
                b.previous()
            } else {
                b.word_left().max(line.start)
            };
            start..b.head
        } else {
            let end = if b.head == line.end {
                b.next()
            } else {
                b.word_right().min(line.end)
            };
            b.head..end
        }
    } else if key == "backspace" && code.is_none() && b.paired_backspace() {
        b.head - 1..b.head + 1
    } else if key == "backspace" {
        b.previous()..b.head
    } else {
        b.head..b.next()
    };
    let protected = sel_empty
        && live.is_some_and(|l| {
            l.code.as_ref().is_some_and(|c| {
                (c.first && range.start < l.range.start) || (c.last && range.end > l.range.end)
            })
        });
    if sel_empty
        && matches!(
            b.virtual_line,
            Some(super::buffer::VirtualLine::AfterFence(_))
        )
    {
        if key == "backspace" {
            b.goto(b.previous(), false);
        }
    } else if !protected {
        delete_range(b, live, range);
    }
}

fn delete_range(b: &mut Buffer, live: Option<&super::live::Live>, range: Range<usize>) {
    if let Some(live) = live
        && let Some(cell) = live.cell
    {
        cell.delete(b, live.range.clone(), range);
    } else {
        b.edit(range, "");
    }
}

impl Viewer {
    fn input_buffer(&mut self) -> Option<&mut Buffer> {
        if let Some(search) = &mut self.find {
            return Some(&mut search.query);
        }
        let ed = self.tabs.active_mut()?.editor.as_mut()?;
        (ed.source || ed.live.is_some()).then_some(&mut ed.buffer)
    }
}

impl EntityInputHandler for Viewer {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let b = self.input_buffer()?;
        let bytes = Buffer::bytes(&b.text, r.start)..Buffer::bytes(&b.text, r.end);
        *actual = Some(b.utf16(bytes.start)..b.utf16(bytes.end));
        Some(b.text.get(bytes)?.to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let b = self.input_buffer()?;
        let sel = b.selection();
        Some(UTF16Selection {
            range: b.utf16(sel.start)..b.utf16(sel.end),
            reversed: b.head < b.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let b = if let Some(search) = &self.find {
            &search.query
        } else {
            &self.tabs.active()?.editor.as_ref()?.buffer
        };
        b.marked.as_ref().map(|r| b.utf16(r.start)..b.utf16(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if let Some(b) = self.input_buffer() {
            b.marked = None;
        }
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.insert_text(r, text, true, cx).is_some() && self.find.is_none() {
            self.complete_image(cx);
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(inserted) = self.insert_text(r, text, false, cx)
            && !inserted.is_empty()
            && let Some(b) = self.input_buffer()
        {
            b.marked = Some(inserted.clone());
            if let Some(sel) = sel {
                let chunk = &b.text[inserted.clone()];
                b.anchor = inserted.start + Buffer::bytes(chunk, sel.start);
                b.head = inserted.start + Buffer::bytes(chunk, sel.end);
            }
        }
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let ed = self.editor()?;
        let at = Buffer::bytes(&ed.buffer.text, r.start);
        ed.caret_bounds(at)
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let ed = self.editor()?;
        Some(ed.buffer.utf16(ed.hit(p)?))
    }
}

#[test]
fn zoom_preserves_source_position_and_preview_anchor() {
    let mut ed = Editor::new("one\ntwo\nthree".into());
    ed.max_scroll_y = px(100.);
    ed.enter(ListOffset::default(), 1.5);
    assert_eq!(ed.anchor(), Some(1.5));
    ed.set_zoom(1.5);
    assert_eq!(ed.line_height(), 36.);
    assert_eq!(ed.scroll.y, px(54.));
    assert_eq!(ed.anchor(), None);
    ed.scroll.y = px(36.);
    ed.max_scroll_y = px(100.);
    assert_eq!(ed.anchor(), Some(1.));
    ed.set_zoom(0.75);
    assert_eq!(ed.scroll.y, px(18.));
    assert_eq!(ed.anchor(), None);
}
