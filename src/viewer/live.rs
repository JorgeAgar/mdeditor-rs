//! Edit one virtual preview row using the source editor's buffer and input handler.
use super::*;
use buffer::Buffer;
use gpui::{ElementInputHandler, HighlightStyle, StyledText, fill, size};
use inline::DisplayText;
use std::{cell::RefCell, ops::Range, rc::Rc};

pub(super) struct Live {
    ix: usize,
    pub range: Range<usize>,
    // Document offsets still refer to the last parse until we leave this row.
    original_end: usize,
    suffix: usize,
    spans: Vec<markdown::EditSpan>,
    rendered: RefCell<Option<Rc<DisplayText>>>,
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

    pub fn hit(&self, _b: &Buffer, p: Point<Pixels>) -> Option<usize> {
        let layout = self.layout.borrow();
        let rendered = self.rendered.borrow();
        let display = rendered.as_ref()?;
        Some(self.range.start + display.source(closest_index(layout.as_ref()?, &display.text, p)))
    }

    // Use visual lines within a wrapped paragraph, then fall back to source
    // navigation when the next line belongs to another row.
    pub fn vertical(&self, b: &Buffer, direction: isize) -> Option<usize> {
        let caret = self.caret_bounds(b.head)?;
        let y = caret.top() + caret.size.height * (direction as f32 + 0.5);
        let bounds = self.layout.borrow().as_ref()?.bounds();
        if y < bounds.top() || y >= bounds.bottom() {
            return None;
        }
        self.hit(b, point(caret.left(), y))
    }

    pub fn caret_bounds(&self, at: usize) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let layout = layout.as_ref()?;
        Some(Bounds::new(
            layout.position_for_index(
                self.rendered
                    .borrow()
                    .as_ref()?
                    .display(at.checked_sub(self.range.start)?),
            )?,
            size(px(2.), layout.line_height()),
        ))
    }
}

impl Tab {
    pub(super) fn live(&self) -> Option<&Live> {
        self.editor.as_ref()?.live.as_ref()
    }

    fn toggle_task(&mut self, ix: usize, p: Point<Pixels>) -> bool {
        let active = self.live().filter(|l| l.ix == ix);
        let left = if let Some(live) = active {
            live.layout
                .borrow()
                .as_ref()
                .map(|layout| layout.bounds().left())
        } else {
            self.hits
                .borrow()
                .iter()
                .map(|hit| hit.layout.bounds())
                .find(|r| r.top() <= p.y && p.y < r.bottom())
                .map(|r| r.left())
        };
        // The 14px checkbox sits one 8px gap before the text.
        if !left.is_some_and(|x| (px(8.)..=px(22.)).contains(&(x - p.x))) {
            return false;
        }
        let start = active.map_or_else(|| self.row_bytes(ix).start, |l| l.range.start);
        let b = &mut self.editor.as_mut().unwrap().buffer;
        let Some(prefix) = commands::prefix(&b.text[b.line(b.row(start))]) else {
            return false;
        };
        let Some(done) = prefix.task else {
            return false;
        };
        let at = start + prefix.len - 3;
        b.edit(at..at + 1, if done { " " } else { "x" });
        self.preview();
        true
    }

    fn row_at(&self, y: Pixels) -> usize {
        let top = self.list.logical_scroll_top().item_ix;
        (top..self.rows.len())
            .find(|&ix| self.list.bounds_for_item(ix).is_none_or(|r| r.bottom() > y))
            .unwrap_or(self.rows.len().saturating_sub(1))
    }

    // A drag over rendered text can include Markdown that isn't visible.
    // Require unambiguous endpoints before replacing a rendered selection.
    fn selected_source(&self, selection: &Selection) -> Option<Range<usize>> {
        let (start, end) = selection.ordered();
        if start.key != end.key {
            let b = &self.editor.as_ref()?.buffer;
            if selection::select_all(&self.doc).as_ref() == Some(selection) {
                return Some(0..b.text.len());
            }
            let hits = self.hits.borrow();
            let endpoint = |pos: &Pos| {
                let h = hits.iter().find(|h| {
                    h.key == pos.key && (h.base..=h.base + h.text.len()).contains(&pos.offset)
                })?;
                let row = self.row_bytes(self.row_at(h.layout.bounds().top()));
                let raw = &b.text[row.clone()];
                let mut matches = raw.match_indices(h.text.as_ref());
                let (at, _) = matches.next()?;
                matches
                    .next()
                    .is_none()
                    .then_some(row.start + at + (pos.offset - h.base))
            };
            let (from, to) = (endpoint(start)?, endpoint(end)?);
            return (from < to).then_some(from..to);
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
            suffix: ed.buffer.text.len() - range.end,
            spans: markdown::edit_spans(&ed.buffer.text[range.clone()]),
            rendered: Default::default(),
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
                live.range.end = b.text.len() - live.suffix;
                let raw = &b.text[live.range.clone()];
                live.spans = markdown::edit_spans(raw);
                if raw.contains('\n') && commands::prefix(&b.text[b.line(b.row(b.head))]).is_some()
                {
                    outside = true;
                }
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
        // Keep the selection in source bytes when the caret crosses a row.
        let anchor = b.anchor;
        if outside || b.head < live.range.start || b.head > live.range.end {
            let at = b.head;
            self.activate(at, true);
            self.editor.as_mut().unwrap().buffer.anchor = anchor;
        } else {
            live.reveal.set(true);
            if live.layout.borrow().is_none() {
                self.list.scroll_to(ListOffset {
                    item_ix: live.ix,
                    offset_in_item: px(0.),
                });
            }
        }
        self.selection = self.rendered_selection();
    }

    // Only convert the two endpoints. The ordinary list still paints every
    // selected row between them, including rows newly scrolled into view.
    fn rendered_selection(&self) -> Option<Selection> {
        let b = &self.editor.as_ref()?.buffer;
        let live = self.live()?;
        if b.anchor == b.head || (live.range.start..=live.range.end).contains(&b.anchor) {
            return None;
        }
        if b.selection() == (0..b.text.len()) {
            return selection::select_all(&self.doc);
        }
        let position = |at: usize| {
            let ix = self.row_for_line(b, b.row(at));
            let row = self.row_bytes(ix);
            let raw = &b.text[row.clone()];
            let mut path = render::row_path(&self.rows[ix]);
            if matches!(self.rows[ix], crate::rows::Row::ListItem { .. }) {
                path.push(0);
            }
            let prefix = commands::prefix(raw).map_or_else(
                || raw.len() - raw.trim_start_matches('#').trim_start().len(),
                |p| p.len,
            );
            let display = DisplayText::new(raw, &markdown::edit_spans(raw), None, prefix);
            Pos {
                key: selection::Key(path.into_iter().map(|i| i as u32).collect()),
                offset: display.display(at.saturating_sub(row.start).min(raw.len())),
            }
        };
        if self.rows.is_empty() {
            return None;
        }
        Some(Selection {
            anchor: position(b.anchor),
            head: position(b.head),
        })
    }

    pub(super) fn live_row(&self) -> Option<LiveRow> {
        let live = self.live()?;
        let b = &self.editor.as_ref()?.buffer;
        live.layout.take();
        let start = live.range.start;
        let raw = &b.text[live.range.clone()];
        let sel = b.selection();
        let local = sel.start.saturating_sub(start).min(raw.len())
            ..sel.end.saturating_sub(start).min(raw.len());
        let marker = commands::prefix(raw)
            .filter(|p| !raw.contains('\n') && p.marker != ">" && local.start >= p.len);
        let prefix = marker.as_ref().map_or(0, |p| p.len);
        let display = Rc::new(DisplayText::new(
            raw,
            &live.spans,
            Some(local.clone()),
            prefix,
        ));
        live.rendered.replace(Some(display.clone()));
        let mut text = display.text.clone();
        text.push(' ');
        let hashes = raw.bytes().take_while(|&c| c == b'#').count();
        let heading =
            ((1..=6).contains(&hashes) && raw[hashes..].starts_with(' ') && !raw.contains('\n'))
                .then_some(hashes as u8);
        Some(LiveRow {
            ix: live.ix,
            heading,
            marker: marker.map(|p| (p.marker.to_owned(), p.task, p.indent.len())),
            compact: matches!(
                self.rows
                    .block_and_offset(live.ix)
                    .map(|_| &self.rows[live.ix]),
                Some(crate::rows::Row::ListItem { last: false, .. })
            ),
            text: text.into(),
            caret: display.display(b.head - start),
            selection: display.display(local.start)..display.display(local.end),
            display,
            layout: live.layout.clone(),
            reveal: live.reveal.clone(),
            list: self.list.clone(),
        })
    }
}

pub(super) struct LiveRow {
    pub ix: usize,
    heading: Option<u8>,
    display: Rc<DisplayText>,
    compact: bool,
    marker: Option<(String, Option<bool>, usize)>,
    pub(super) text: SharedString,
    caret: usize,
    selection: Range<usize>,
    layout: Rc<RefCell<Option<TextLayout>>>,
    reveal: Rc<std::cell::Cell<bool>>,
    list: ListState,
}

impl LiveRow {
    pub(super) fn highlights(&self, theme: Theme) -> Vec<(Range<usize>, HighlightStyle)> {
        self.display.highlights(theme, self.selection.clone())
    }

    pub fn render(&self, theme: Theme) -> AnyElement {
        let text = StyledText::new(self.text.clone()).with_highlights(self.highlights(theme));
        let layout = text.layout().clone();
        let slot = self.layout.clone();
        let reveal = self.reveal.clone();
        let list = self.list.clone();
        let caret = self.caret;
        let selected = !self.selection.is_empty();
        let overlay = canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if let Some(p) = layout.position_for_index(caret) {
                    let h = layout.line_height();
                    if !selected {
                        window.paint_quad(fill(Bounds::new(p, size(px(1.), h)), theme.fg));
                    }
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
        let mut body = div()
            .relative()
            .w_full()
            .min_w_0()
            .cursor_text()
            .when_some(self.heading, |d, level| {
                let (scale, weight) = render::heading_style(level);
                d.text_size(px(render::BASE_SIZE * scale))
                    .font_weight(weight)
                    .line_height(gpui::relative(1.25))
                    .mt(px(render::BASE_SIZE * 0.75))
                    .when(level <= 2, |d| d.pb(px(9.)))
            })
            .child(text)
            .child(overlay);
        if let Some((marker, task, indent)) = &self.marker {
            if *task == Some(true) {
                body = body.line_through().text_color(theme.muted);
            }
            let bullet = match task {
                Some(done) => render::checkbox(*done, &theme),
                None => div().text_color(theme.muted).child(
                    if matches!(marker.as_str(), "-" | "+" | "*") {
                        "•".to_owned()
                    } else {
                        marker.clone()
                    },
                ),
            };
            body = div()
                .flex()
                .w_full()
                .pl(px(*indent as f32 * 16.))
                .gap_2()
                .child(
                    div()
                        .min_w(px(18.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(bullet),
                )
                .child(body.flex_1());
        }
        render::row_frame(
            self.ix,
            if self.compact {
                render::RowPad::Sm
            } else {
                render::RowPad::Block
            },
            body.into_any_element(),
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
        let past_end = tab
            .list
            .bounds_for_item(ix)
            .is_some_and(|bounds| e.position.y >= bounds.bottom());
        let tab = self.tabs.active_mut().unwrap();
        if !tab.ensure_editor() {
            cx.notify();
            return;
        }
        tab.selection = None;
        self.selecting = None;
        if past_end {
            let end = tab.editor.as_ref().unwrap().buffer.text.len();
            tab.activate(end, true);
            cx.notify();
            return;
        }
        if tab.toggle_task(ix, e.position) {
            cx.notify();
            return;
        }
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
            let anchor = tab.editor.as_ref().unwrap().buffer.anchor;
            tab.activate(range.start + offset, false);
            if e.modifiers.shift {
                tab.editor.as_mut().unwrap().buffer.anchor = anchor;
                tab.selection = tab.rendered_selection();
            }
        }
        cx.notify();
    }

    pub(super) fn live_drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.dragging() || self.thumb_drag.is_some() {
            return;
        }
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let Some(live) = tab.live() else { return };
        let ix = tab.row_at(e.position.y);
        let b = &tab.editor.as_ref().unwrap().buffer;
        let at = if ix == live.ix {
            live.hit(b, e.position)
        } else {
            let range = tab.row_bytes(ix);
            let raw = &b.text[range.clone()];
            text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position)
                .map(|h| range.start + source_offset(raw, &h.text, h.pos.offset - h.base))
        };
        if let Some(at) = at {
            tab.editor.as_mut().unwrap().buffer.goto(at, true);
            tab.update_live();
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
    let rendered = DisplayText::new(raw, &markdown::edit_spans(raw), None, 0);
    if let Some(start) = rendered.text.find(visible) {
        return rendered.source(start + at);
    }
    let word = selection::word_at(visible, at);
    if !word.is_empty()
        && let Some(start) = raw.find(&visible[word.clone()])
    {
        return start + at.clamp(word.start, word.end) - word.start;
    }
    selection::floor_boundary(raw, at.min(raw.len()))
}
