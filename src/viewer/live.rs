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

    fn row_bytes(&self, ix: usize) -> Range<usize> {
        let b = &self.editor.as_ref().unwrap().buffer;
        if self.rows.is_empty() {
            return 0..b.text.len();
        }
        let span = self.span(b, ix);
        b.lines[span.start]..b.line(span.end - 1).end
    }

    fn activate(&mut self, at: usize, reveal: bool) {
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
    pub(super) fn toggle_live(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.live().is_some() {
            tab.preview();
        } else if tab.ensure_editor() {
            let source = tab.editing();
            if source {
                tab.show_preview();
            } else {
                tab.preview();
            }
            let at = if source {
                tab.editor.as_ref().unwrap().buffer.head
            } else {
                tab.row_bytes(tab.list.logical_scroll_top().item_ix).start
            };
            tab.activate(at, false);
            tab.selection = None;
            tab.motion.stop();
        }
        self.selecting = None;
        self.menu = None;
        cx.notify();
    }

    pub(super) fn live_click(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let top = tab.list.logical_scroll_top().item_ix;
        let ix = (top..tab.rows.len())
            .take_while(|&i| tab.list.bounds_for_item(i).is_some())
            .find(|&i| {
                tab.list
                    .bounds_for_item(i)
                    .is_some_and(|r| r.bottom() > e.position.y)
            })
            .unwrap_or(tab.rows.len().saturating_sub(1));
        let hit = text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position);
        let entering = tab.live().is_none();
        if entering {
            self.toggle_live(cx);
        }
        let tab = self.tabs.active_mut().unwrap();
        let Some(live) = tab.live() else { return };
        if !entering && live.ix == ix {
            let ed = tab.editor.as_mut().unwrap();
            if let Some(at) = ed.live.as_ref().unwrap().hit(&ed.buffer, e.position) {
                ed.select_at(at, e);
            }
        } else {
            let range = tab.row_bytes(ix);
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

    pub(super) fn live_input(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let tab = self.tabs.active().unwrap();
        let live = tab.live().unwrap();
        let list = tab.list.clone();
        let ix = live.ix;
        let pending = live.reveal.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                // If the caret row was outside the laid-out region, its
                // overlay did not paint. Bring it into the next frame.
                if pending.get()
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
