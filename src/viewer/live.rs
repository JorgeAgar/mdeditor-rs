//! Edit one virtual preview row using the source editor's buffer and input handler.
use super::*;
use buffer::Buffer;
use gpui::{ElementInputHandler, HighlightStyle, StyledText, fill, size};
use std::{cell::RefCell, ops::Range, rc::Rc};

pub(super) struct Live {
    ix: usize,
    pub range: Range<usize>,
    // Document offsets still refer to the last parse until we leave this row.
    original_end: usize,
    layout: Rc<RefCell<Option<TextLayout>>>,
    reveal: Rc<std::cell::Cell<bool>>,
}

impl Live {
    pub fn translate(&self, offset: usize) -> usize {
        if offset >= self.original_end {
            offset - self.original_end + self.range.end
        } else {
            offset
        }
    }

    pub fn hit(&self, b: &Buffer, p: Point<Pixels>) -> Option<usize> {
        let layout = self.layout.borrow();
        let text = &b.text[self.range.clone()];
        Some(self.range.start + closest_index(layout.as_ref()?, text, p).min(text.len()))
    }

    pub fn caret_bounds(&self, at: usize) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let layout = layout.as_ref()?;
        Some(Bounds::new(
            layout.position_for_index(at.checked_sub(self.range.start)?)?,
            size(px(2.), layout.line_height()),
        ))
    }
}

impl Tab {
    pub(super) fn live(&self) -> Option<&Live> {
        self.editor.as_ref()?.live.as_ref()
    }

    fn row_at(&self, y: Pixels) -> usize {
        let top = self.list.logical_scroll_top().item_ix;
        (top..self.rows.len())
            .find(|&ix| self.list.bounds_for_item(ix).is_none_or(|r| r.bottom() > y))
            .unwrap_or(self.rows.len().saturating_sub(1))
    }

    // A drag over rendered text can include Markdown that isn't visible.
    // Replace only a span that matches the selected bytes in a single row.
    fn selected_source(&self, selection: &Selection) -> Option<Range<usize>> {
        let (start, end) = selection.ordered();
        if start.key != end.key {
            return None;
        }
        let hits = self.hits.borrow();
        let hit = hits.iter().find(|h| {
            h.key == start.key && h.base <= start.offset && end.offset <= h.base + h.text.len()
        })?;
        let range = self.row_bytes(self.row_at(hit.layout.bounds().top()));
        let raw = &self.editor.as_ref()?.buffer.text[range.clone()];
        let local = start.offset - hit.base..end.offset - hit.base;
        let selected = hit.text.get(local.clone())?;
        let offset = if let Some(pos) = raw.find(hit.text.as_ref()) {
            pos + local.start
        } else {
            let mut matches = raw.match_indices(selected);
            let (pos, _) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            pos
        };
        let at = range.start + offset;
        Some(at..at + selected.len())
    }

    fn row_bytes(&self, ix: usize) -> Range<usize> {
        let b = &self.editor.as_ref().unwrap().buffer;
        if self.rows.is_empty() {
            return 0..b.text.len();
        }
        let span = self.span(b, ix);
        b.lines[span.start]..b.line(span.end - 1).end
    }

    pub(super) fn activate(&mut self, at: usize, reveal: bool) {
        self.preview();
        let b = &self.editor.as_ref().unwrap().buffer;
        let line = b.row(at);
        let low = self.row_for_line(b, line);
        let mut range = self.row_bytes(low);
        // Blank separators have no rendered row. Include the caret line.
        range.start = range.start.min(b.lines[line]);
        range.end = range.end.max(b.line(line).end);
        let ed = self.editor.as_mut().unwrap();
        ed.buffer.goto(at, false);
        ed.buffer.last_change = None;
        ed.last_preview = None;
        ed.live = Some(Live {
            ix: low,
            original_end: range.end,
            range,
            layout: Default::default(),
            reveal: Rc::new(std::cell::Cell::new(reveal)),
        });
        if self.rows.is_empty() {
            self.list.reset(1);
        }
        if reveal && low < self.list.logical_scroll_top().item_ix {
            self.list.scroll_to(ListOffset {
                item_ix: low,
                offset_in_item: px(0.),
            });
        }
    }

    pub(super) fn update_live(&mut self) {
        let ed = self.editor.as_mut().unwrap();
        let Some(live) = ed.live.as_mut() else { return };
        let b = &mut ed.buffer;
        let mut outside = false;
        if let Some(old) = b.last_change.take() {
            outside = old.start < live.range.start || old.end > live.range.end;
            if !outside {
                live.range.end = live.range.end - old.end + b.head;
                // The first text on a new line can create a new preview row.
                // Re-evaluate the structure once, then keep typing locally.
                if old.start > live.range.start
                    && old.start == b.lines[b.row(old.start)]
                    && b.head > old.start
                    && !b.text[old.start..b.head].trim().is_empty()
                {
                    outside = true;
                }
            }
        }
        // Do not extend a selection into hidden Markdown.
        if !outside && b.anchor != b.head {
            b.head = b.head.clamp(live.range.start, live.range.end);
        }
        if outside || b.head < live.range.start || b.head > live.range.end {
            let at = b.head;
            self.activate(at, true);
        } else {
            live.reveal.set(true);
            if live.layout.borrow().is_none() {
                self.list.scroll_to(ListOffset {
                    item_ix: live.ix,
                    offset_in_item: px(0.),
                });
            }
        }
    }

    pub(super) fn live_row(&self) -> Option<LiveRow> {
        let live = self.live()?;
        let b = &self.editor.as_ref()?.buffer;
        live.layout.take();
        let mut text = b.text[live.range.clone()].replace(['\t', '\r'], " ");
        text.push(' '); // Give empty lines and the final caret a layout position.
        let start = live.range.start;
        let sel = b.selection();
        Some(LiveRow {
            ix: live.ix,
            heading: self.rows.block_and_offset(live.ix).and_then(|(block, _)| {
                match self.doc.blocks[block] {
                    Block::Heading { level, .. } if !text.contains('\n') => Some(level),
                    _ => None,
                }
            }),
            text: text.into(),
            caret: b.head - start,
            selection: sel.start - start..sel.end - start,
            layout: live.layout.clone(),
            reveal: live.reveal.clone(),
            list: self.list.clone(),
        })
    }
}

pub(super) struct LiveRow {
    pub ix: usize,
    heading: Option<u8>,
    text: SharedString,
    caret: usize,
    selection: Range<usize>,
    layout: Rc<RefCell<Option<TextLayout>>>,
    reveal: Rc<std::cell::Cell<bool>>,
    list: ListState,
}

impl LiveRow {
    pub(super) fn highlight(&self, theme: Theme) -> Option<(Range<usize>, HighlightStyle)> {
        (!self.selection.is_empty()).then(|| {
            (
                self.selection.clone(),
                HighlightStyle {
                    background_color: Some(theme.selection),
                    ..Default::default()
                },
            )
        })
    }

    pub fn render(&self, theme: Theme) -> AnyElement {
        let text = StyledText::new(self.text.clone()).with_highlights(self.highlight(theme));
        let layout = text.layout().clone();
        let slot = self.layout.clone();
        let reveal = self.reveal.clone();
        let list = self.list.clone();
        let caret = self.caret;
        let overlay = canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if let Some(p) = layout.position_for_index(caret) {
                    let h = layout.line_height();
                    window.paint_quad(fill(Bounds::new(p, size(px(2.), h)), theme.accent));
                    if reveal.replace(false) {
                        let view = list.viewport_bounds();
                        let dy =
                            (p.y - view.top()).min(px(0.)) + (p.y + h - view.bottom()).max(px(0.));
                        if dy != px(0.) {
                            window.defer(cx, move |w, _| {
                                list.scroll_by(dy);
                                w.refresh();
                            });
                        }
                    }
                }
                slot.replace(Some(layout));
            },
        )
        .absolute()
        .size_full();
        render::row_frame(
            self.ix,
            render::RowPad::Block,
            div()
                .relative()
                .w_full()
                .when_some(self.heading, |d, level| {
                    let (scale, weight) = render::heading_style(level);
                    d.text_size(px(render::BASE_SIZE * scale))
                        .font_weight(weight)
                        .line_height(gpui::relative(1.25))
                        .mt(px(render::BASE_SIZE * 0.75))
                        .when(level <= 2, |d| d.pb_2().border_b_1())
                })
                .cursor_text()
                .bg(theme.bar_bg)
                .border_l_2()
                .border_color(theme.accent)
                .pl_1()
                .child(text)
                .child(overlay)
                .into_any_element(),
        )
    }
}

impl Viewer {
    // A preview with no focused block still accepts text. Load source only
    // on the first edit, keeping opening and scrolling independent of it.
    pub(super) fn begin_typing(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.editing() || tab.live().is_some() {
            return;
        }
        if !tab.ensure_editor() {
            cx.notify();
            return;
        }
        tab.preview();
        let top = tab.list.logical_scroll_top();
        let ed = tab.editor.as_ref().unwrap();
        let range = if let Some(sel) = tab.selection.as_ref().filter(|s| !s.is_empty()) {
            let Some(range) = tab.selected_source(sel) else {
                return;
            };
            range
        } else if ed.same_preview(top) {
            ed.buffer.head..ed.buffer.head
        } else {
            let at = tab.row_bytes(top.item_ix).start;
            at..at
        };
        tab.activate(range.start, true);
        if !range.is_empty() {
            tab.editor.as_mut().unwrap().buffer.goto(range.end, true);
        }
        tab.selection = None;
        tab.motion.stop();
        cx.notify();
    }

    pub(super) fn live_click(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let ix = tab.row_at(e.position.y);
        let hit = text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position);
        let tab = self.tabs.active_mut().unwrap();
        if !tab.ensure_editor() {
            cx.notify();
            return;
        }
        tab.selection = None;
        self.selecting = None;
        if tab.live().is_some_and(|l| l.ix == ix) {
            let ed = tab.editor.as_mut().unwrap();
            if let Some(at) = ed.live.as_ref().unwrap().hit(&ed.buffer, e.position) {
                ed.select_at(at, e);
            }
        } else {
            if tab.live().is_none() {
                tab.preview();
            }
            let range = tab.row_bytes(ix.min(tab.rows.len().saturating_sub(1)));
            let raw = &tab.editor.as_ref().unwrap().buffer.text[range.clone()];
            let offset = hit.map_or(0, |h| source_offset(raw, &h.text, h.pos.offset - h.base));
            tab.activate(range.start + offset, false);
        }
        cx.notify();
    }

    pub(super) fn live_drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.dragging()
            && let Some(ed) = self.editor()
            && let Some(live) = &ed.live
            && let Some(at) = live.hit(&ed.buffer, e.position)
        {
            ed.buffer.goto(at, true);
            cx.notify();
        }
    }

    pub(super) fn preview_input(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let reveal = tab
            .live()
            .map(|l| (tab.list.clone(), l.ix, l.reveal.clone()));
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                // If the caret row was outside the laid-out region, its
                // overlay did not paint. Bring it into the next frame.
                if let Some((list, ix, pending)) = reveal
                    && pending.get()
                    && list.bounds_for_item(ix).is_none_or(|row| {
                        let viewport = list.viewport_bounds();
                        row.top() >= viewport.bottom() || row.bottom() <= viewport.top()
                    })
                {
                    window.defer(cx, move |w, _| {
                        list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(0.),
                        });
                        w.refresh();
                    });
                }
                window.handle_input(
                    &view.read(cx).focus,
                    ElementInputHandler::new(bounds, view.clone()),
                    cx,
                );
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
}

fn source_offset(raw: &str, visible: &str, at: usize) -> usize {
    if let Some(start) = raw.find(visible) {
        return start + at;
    }
    let word = selection::word_at(visible, at);
    if !word.is_empty()
        && let Some(start) = raw.find(&visible[word.clone()])
    {
        return start + at.clamp(word.start, word.end) - word.start;
    }
    selection::floor_boundary(raw, at.min(raw.len()))
}
