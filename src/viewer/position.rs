//! Translate between Markdown lines and virtual preview rows at mode changes.
use super::buffer::Buffer;
use super::*;
use crate::rows::{CODE_CHUNK_LINES, Row};

impl Tab {
    pub(super) fn source_line(&self, b: &Buffer, ix: usize) -> usize {
        let Some((block, part)) = self.rows.block_and_offset(ix) else {
            return b.lines.len();
        };
        let translate = |offset| self.live().map_or(offset, |l| l.translate(offset));
        let start = translate(self.doc.starts[block]);
        let child = match self.rows[ix] {
            Row::ListItem { item, .. } => Some(item),
            Row::TableBody { row, .. } => Some(row),
            Row::QuoteBlock { child, .. } => Some(child),
            Row::CodeChunk { first: false, .. } => {
                let line = b.row(start);
                let text = b
                    .text
                    .get(start..)
                    .unwrap_or_default()
                    .trim_start_matches('\u{feff}');
                let fence = usize::from(text.starts_with("```") || text.starts_with("~~~"));
                return line + fence + part * CODE_CHUNK_LINES;
            }
            _ => None,
        };
        b.row(
            child
                .and_then(|i| {
                    self.doc
                        .children
                        .get(&block)?
                        .get(i)
                        .copied()
                        .map(translate)
                })
                .unwrap_or(start),
        )
    }

    // Ignore blank separators at the end of a block. They have no preview row.
    pub(super) fn span(&self, b: &Buffer, ix: usize) -> std::ops::Range<usize> {
        let start = self.source_line(b, ix).min(b.lines.len() - 1);
        let mut end = self.source_line(b, ix + 1).min(b.lines.len());
        while end > start + 1 && b.text[b.line(end - 1)].trim().is_empty() {
            end -= 1;
        }
        start..end.max(start + 1)
    }

    pub(super) fn row_for_line(&self, b: &Buffer, line: usize) -> usize {
        let mut low = 0;
        let mut high = self.rows.len();
        while low + 1 < high {
            let mid = low + (high - low) / 2;
            if self.source_line(b, mid) <= line {
                low = mid;
            } else {
                high = mid;
            }
        }
        low
    }

    pub(super) fn show_source(&mut self) {
        let top = self.list.logical_scroll_top();
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        if ed.same_preview(top) {
            self.editor.as_mut().unwrap().source = true;
            return;
        }
        let b = &ed.buffer;
        let at_start = top.item_ix == 0 && top.offset_in_item == px(0.);
        let at_end = !at_start && self.room().at_edge(1.);
        let line = if at_start {
            0.
        } else if at_end {
            b.lines.len() as f32
        } else {
            let span = self.span(b, top.item_ix);
            let fraction = self.list.bounds_for_item(top.item_ix).map_or(0., |bounds| {
                f32::from(top.offset_in_item) / f32::from(bounds.size.height).max(1.)
            });
            span.start as f32 + fraction * span.len() as f32
        };
        self.editor.as_mut().unwrap().enter(top, line);
    }

    pub(super) fn show_preview(&mut self) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        let anchor = ed.anchor();
        self.preview();
        let Some(line) = anchor else { return };
        let fraction = if line == 0. || self.rows.is_empty() {
            self.scroll_to_top();
            0.
        } else if line.is_infinite() {
            self.scroll_to_end();
            0.
        } else {
            let b = &self.editor.as_ref().unwrap().buffer;
            let low = self.row_for_line(b, line as usize);
            let span = self.span(b, low);
            let fraction = ((line - span.start as f32) / span.len() as f32).clamp(0., 1.);
            self.list.scroll_to(ListOffset {
                item_ix: low,
                offset_in_item: px(0.),
            });
            fraction
        };
        let top = self.list.logical_scroll_top();
        let ed = self.editor.as_mut().unwrap();
        ed.last_preview = Some(top);
        ed.pending = Some((top.item_ix, fraction));
    }

    // Only after layout do we know the height of a newly visited row.
    pub(super) fn finish_switch(&mut self, window: &mut Window, cx: &mut Context<Viewer>) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        let Some((ix, fraction)) = ed.pending.take() else {
            return;
        };
        let list = self.list.clone();
        let id = self.id;
        let view = cx.weak_entity();
        window.defer(cx, move |_, cx| {
            view.update(cx, |v, cx| {
                let Some(tab) = v.tabs.active_mut().filter(|t| t.id == id && !t.editing()) else {
                    return;
                };
                let top = list.logical_scroll_top();
                if top.item_ix == ix
                    && top.offset_in_item == px(0.)
                    && fraction > 0.
                    && let Some(bounds) = list.bounds_for_item(ix)
                {
                    list.scroll_to(ListOffset {
                        item_ix: ix,
                        offset_in_item: bounds.size.height * fraction,
                    });
                    cx.notify();
                }
                if let Some(ed) = tab.editor.as_mut() {
                    ed.last_preview = Some(list.logical_scroll_top());
                }
            })
            .ok();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row_positions_include_hidden_text_and_nested_items() {
        let src = "\u{feff}---\ntitle: Example\n---\n\n# Intro\n\n- one\n  - child\n- two\n\n| H |\n|---|\n| α |\n| β |\n\n> first\n>\n> second\n";
        let tab = Tab::new("example.md".into(), Ok((markdown::parse(src), None)));
        let b = Buffer::new(src.into());
        let lines = (0..tab.rows.len())
            .map(|i| tab.source_line(&b, i))
            .collect::<Vec<_>>();
        assert_eq!(lines, [4, 6, 8, 10, 12, 13, 15, 17]);
    }
}
