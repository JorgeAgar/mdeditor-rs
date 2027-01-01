//! Shortcut-only find. Search the same pieces Preview copies, or the open Source buffer.
use super::{buffer::Buffer, *};
use gpui::Keystroke;
use std::ops::Range;

pub(super) const HEIGHT: f32 = 38.;

pub(super) struct Search {
    doc: u64,
    source: bool,
    pub query: Buffer,
    results: Vec<(selection::Key, Range<usize>)>,
    current: usize,
    reveal: std::cell::Cell<bool>,
}

// Lowercasing can change byte lengths (e.g. İ and ẞ). Only build an offset
// map when a character changes width, and reject partial expansions.
fn matches(text: &str, needle: &str, mut add: impl FnMut(Range<usize>)) {
    let mut lower = String::with_capacity(text.len());
    let mut offsets = Vec::new();
    for (i, ch) in text.char_indices() {
        let start = lower.len();
        lower.extend(ch.to_lowercase());
        if lower.len() - start != ch.len_utf8() {
            offsets.push((start, i));
            offsets.push((lower.len(), i + ch.len_utf8()));
        }
    }
    let original = |at: usize| {
        let n = offsets.partition_point(|&(pos, _)| pos <= at);
        if n == 0 {
            return Some(at);
        }
        let (pos, byte) = offsets[n - 1];
        (n % 2 == 0 || pos == at).then_some(byte + (at - pos))
    };
    for (i, _) in lower.match_indices(needle) {
        if let (Some(start), Some(end)) = (original(i), original(i + needle.len())) {
            add(start..end);
        }
    }
}

impl Search {
    pub(super) fn applies(&self, tab: &Tab) -> bool {
        tab.doc_id == self.doc && tab.editing() == self.source && tab.confirm_close.is_none()
    }

    fn refresh(&mut self, tab: &mut Tab) {
        self.current = 0;
        self.results.clear();
        let needle: String = self
            .query
            .text
            .chars()
            .flat_map(char::to_lowercase)
            .collect();
        if !needle.is_empty() {
            if let Some(ed) = tab.editor.as_ref().filter(|ed| ed.source) {
                matches(&ed.buffer.text, &needle, |r| {
                    self.results.push((selection::Key::default(), r))
                });
            } else {
                for piece in selection::pieces(&tab.doc) {
                    matches(piece.text, &needle, |r| {
                        self.results.push((piece.key.clone(), r))
                    });
                }
            }
        }
        self.show(tab);
    }

    fn show(&self, tab: &mut Tab) {
        let result = self.results.get(self.current);
        tab.motion.stop();
        tab.scroll_rest = 0.;
        if let Some(ed) = tab.editor.as_mut().filter(|ed| ed.source) {
            let b = &mut ed.buffer;
            if let Some((_, r)) = result {
                b.goto(r.start, false);
                b.goto(r.end, true);
                ed.reveal = true;
            } else {
                b.goto(b.head, false);
            }
            return;
        }
        tab.selection = None;
        let Some((key, r)) = result else { return };
        let pos = |offset| Pos {
            key: key.clone(),
            offset,
        };
        tab.selection = Some(Selection {
            anchor: pos(r.start),
            head: pos(r.end),
            all: false,
        });
        let block = key.0[0] as usize;
        let child = key.0.get(1).map(|&i| i as usize);
        if let Some(mut row) = tab.rows.row_for_place(Place { block, child }) {
            match tab.rows[row] {
                crate::rows::Row::TableHeader { .. } => row += child.unwrap_or_default(),
                crate::rows::Row::CodeChunk { .. } => {
                    while let crate::rows::Row::CodeChunk {
                        end, last: false, ..
                    } = tab.rows[row]
                    {
                        if r.start < end {
                            break;
                        }
                        row += 1;
                    }
                }
                _ => {}
            }
            let viewport = tab.list.viewport_bounds();
            if tab.list.bounds_for_item(row).is_none_or(|bounds| {
                bounds.bottom() <= viewport.top() || bounds.top() >= viewport.bottom()
            }) {
                tab.list.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
            }
            self.reveal.set(true);
        }
    }

    pub(super) fn bar(&self, t: Theme) -> impl IntoElement {
        let b = &self.query;
        let sel = b.selection();
        let count = if self.results.is_empty() {
            "0 / 0".to_owned()
        } else {
            format!("{} / {}", self.current + 1, self.results.len())
        };
        div()
            .w_full()
            .h(px(HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .bg(t.bar_bg)
            .border_b_1()
            .border_color(t.border)
            .text_sm()
            .text_color(t.muted)
            .child("Find")
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.accent)
                    .rounded_md()
                    .px_2()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .text_color(t.fg)
                    .child(b.text[..sel.start].to_owned())
                    .child(div().bg(t.selection).child(b.text[sel.clone()].to_owned()))
                    .when(sel.is_empty(), |d| {
                        d.child(div().w(px(1.)).h(px(17.)).bg(t.accent))
                    })
                    .child(b.text[sel.end..].to_owned()),
            )
            .child(count)
            .child("Enter ↓   Shift+Enter ↑   Esc")
    }
}

impl Viewer {
    // After layout the exact line is available, even inside a very tall row.
    pub(super) fn find_scroll(&self) -> Option<(ListState, Pixels)> {
        if !self.find.as_ref()?.reveal.replace(false) {
            return None;
        }
        let tab = self.tabs.active()?;
        let pos = &tab.selection.as_ref()?.anchor;
        let hits = tab.hits.borrow();
        let hit = hits.iter().find(|hit| {
            hit.key == pos.key && (hit.base..hit.base + hit.text.len()).contains(&pos.offset)
        })?;
        let point = hit.layout.position_for_index(pos.offset - hit.base)?;
        let view = tab.list.viewport_bounds();
        let dy = (point.y - view.top()).min(px(0.))
            + (point.y + hit.layout.line_height() - view.bottom()).max(px(0.));
        (dy != px(0.)).then(|| (tab.list.clone(), dy))
    }

    pub(super) fn open_find(&mut self, cx: &mut Context<Self>) {
        self.dismiss_completion(cx);
        self.menu = None;
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.live().is_some() {
            tab.preview();
        }
        let search = self.find.get_or_insert_with(|| {
            Box::new(Search {
                doc: tab.doc_id,
                source: tab.editing(),
                query: Buffer::new(String::new()),
                results: Vec::new(),
                current: 0,
                reveal: Default::default(),
            })
        });
        search.query.goto(0, false);
        search.query.goto(search.query.text.len(), true);
        cx.notify();
    }

    pub(super) fn refresh_find(&mut self, cx: &mut Context<Self>) {
        if let (Some(s), Some(tab)) = (&mut self.find, self.tabs.active_mut()) {
            s.refresh(tab);
            cx.notify();
        }
    }

    pub(super) fn find_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let (Some(s), Some(tab)) = (&mut self.find, self.tabs.active_mut()) else {
            return false;
        };
        let b = &mut s.query;
        let shift = k.modifiers.shift;
        let ctrl = k.modifiers.control || k.modifiers.platform;
        let sel = b.selection();
        match k.key.as_str() {
            "escape" => self.find = None,
            "enter" => {
                let n = s.results.len();
                if n != 0 {
                    s.current = if shift {
                        (s.current + n - 1) % n
                    } else {
                        (s.current + 1) % n
                    };
                    s.show(tab);
                }
            }
            "a" if ctrl => {
                b.goto(0, false);
                b.goto(b.text.len(), true);
            }
            "c" | "x" if ctrl => {
                if !sel.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        b.text[sel.clone()].to_owned(),
                    ));
                    if k.key == "x" {
                        b.edit(sel, "");
                        s.refresh(tab);
                    }
                }
            }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|v| v.text()) {
                    b.edit(sel, text.lines().next().unwrap_or_default());
                    s.refresh(tab);
                }
            }
            "left" => b.goto(if ctrl { b.word_left() } else { b.previous() }, shift),
            "right" => b.goto(if ctrl { b.word_right() } else { b.next() }, shift),
            "home" => b.goto(0, shift),
            "end" => b.goto(b.text.len(), shift),
            "backspace" | "delete" => {
                let range = if !sel.is_empty() {
                    sel
                } else if k.key == "backspace" {
                    b.previous()..b.head
                } else {
                    b.head..b.next()
                };
                b.edit(range, "");
                s.refresh(tab);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

#[test]
fn unicode_offsets_survive_expansion_and_contraction() {
    let mut hits = Vec::new();
    matches("İẞÉé", "é", |r| hits.push(r));
    assert_eq!(hits, [5..7, 7..9]);
    matches("İ", "i", |_| panic!("partial expansion"));
    matches("İẞ", "i\u{307}ß", |r| assert_eq!(r, 0..5));
}
