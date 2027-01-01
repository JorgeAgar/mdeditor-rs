//! Edit one virtual preview row using the source editor's buffer and input handler.
use super::*;
use buffer::{Buffer, VirtualLine};
use gpui::{ElementInputHandler, HighlightStyle, StyledText, fill, size};
use inline::DisplayText;
use std::{cell::RefCell, ops::Range, rc::Rc};

pub(super) struct Live {
    pub ix: usize,
    pub grid: Option<table::grid::Grid>,
    pub range: Range<usize>,
    pub cell: Option<table::Cell>,
    pub code: Option<code::Code>,
    pub trailing: bool,
    after_fence: bool,
    after_table: bool,
    has_rule: bool,
    ends_with_rule: bool,
    // Document offsets still refer to the last parse until we leave this row.
    original_end: usize,
    suffix: usize,
    spans: Vec<markdown::EditSpan>,
    rendered: RefCell<Option<Rc<DisplayText>>>,
    layout: Rc<RefCell<Option<TextLayout>>>,
    reveal: Rc<std::cell::Cell<bool>>,
}

// GPUI reports a soft wrap's shared byte index at the end of the
// preceding line. A cell caret there belongs to the next visual line.
fn caret_position(layout: &TextLayout, at: usize, cell: bool) -> Option<Point<Pixels>> {
    let p = layout.position_for_index(at)?;
    // The extra space used to paint the end caret may wrap by itself.
    // It is never a continuation line of the Markdown cell.
    if cell && at < layout.len().saturating_sub(1) {
        let y = p.y + layout.line_height();
        let left = layout.bounds().left();
        let probe = point(left, y + layout.line_height() * 0.5);
        if probe.y < layout.bounds().bottom() && layout.index_for_position(probe) == Ok(at) {
            return Some(point(left, y));
        }
    }
    Some(p)
}

// A cheap invalidation check. The parser decides whether this is a
// thematic break in its surrounding container.
fn possible_rule(mut line: &str) -> bool {
    line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let Some(marker @ (b'-' | b'*' | b'_')) = line.trim_end().bytes().next_back() else {
        return false;
    };
    loop {
        line = line.trim_start_matches([' ', '\t']);
        if let Some(rest) = line.strip_prefix('>') {
            line = rest;
            continue;
        }
        let mut marks = line.bytes().filter(|b| !b.is_ascii_whitespace());
        if marks.next() == Some(marker)
            && marks.next() == Some(marker)
            && marks.next() == Some(marker)
            && marks.all(|b| b == marker)
        {
            return true;
        }
        if let Some(rest) = line.strip_prefix("[^")
            && let Some((_, after)) = rest.split_once("]:")
        {
            line = after;
            continue;
        }
        let Some((head, rest)) = line.split_once([' ', '\t']) else {
            return false;
        };
        let is_list = matches!(head, "-" | "*" | "+")
            || head
                .strip_suffix(['.', ')'])
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
        if !is_list {
            return false;
        }
        line = rest;
    }
}

impl Live {
    pub(super) fn word_display(&self, b: &Buffer) -> DisplayText {
        let raw = &b.text[self.range.clone()];
        if self.cell.is_some() {
            DisplayText::cell(raw, &self.spans, None)
        } else {
            DisplayText::new(raw, &self.spans, None, 0)
        }
    }

    // Restart a word search outside a hidden delimiter. Use the chunk
    // boundary, since whitespace can span several source lines.
    pub fn word_edge(&self, b: &Buffer, at: usize) -> Option<usize> {
        let code = self.code.as_ref()?;
        if code.first && at < self.range.start {
            let opening = b.row(self.range.start).checked_sub(1)?;
            return Some(b.lines[opening]);
        }
        if code.last && at > self.range.end && code.closing.is_none() {
            let closing = b.row(self.range.end) + usize::from(!code.missing_line);
            if closing < b.lines.len() {
                return Some(b.line(closing).end);
            }
        }
        None
    }

    // A fence occupies a source line but has no caret positions in Preview.
    pub fn skip_fence(&self, b: &Buffer, at: usize, vertical: bool) -> usize {
        let Some(code) = &self.code else { return at };
        let row = b.row(b.head);
        if at < self.range.start && code.first {
            if row < 2 {
                return self.range.start;
            }
            return if vertical {
                b.vertical(-2)
            } else {
                b.line(row - 2).end
            };
        }
        if at > self.range.end && code.last && code.closing.is_none() {
            let next = row + if code.missing_line { 1 } else { 2 };
            if next >= b.lines.len() {
                return b.text.len();
            }
            return if vertical {
                b.vertical((next - row) as isize)
            } else {
                b.lines[next]
            };
        }
        at
    }

    pub fn current_range(&self, b: &Buffer) -> Range<usize> {
        let end = b
            .text
            .len()
            .saturating_sub(self.suffix)
            .max(self.range.start)
            .min(b.text.len());
        self.range.start..end
    }

    pub fn translate(&self, offset: usize) -> usize {
        if offset >= self.original_end {
            offset - self.original_end + self.range.end
        } else {
            offset
        }
    }

    pub fn hit(&self, p: Point<Pixels>) -> Option<usize> {
        let layout = self.layout.borrow();
        let rendered = self.rendered.borrow();
        let display = rendered.as_ref()?;
        Some(self.range.start + display.source(closest_index(layout.as_ref()?, &display.text, p)))
    }

    // Use visual lines within a wrapped paragraph, then fall back to source
    // navigation when the next line belongs to another row.
    pub fn vertical(&self, b: &Buffer, direction: isize) -> Option<usize> {
        // The virtual line shares its source offset with the last table row.
        if self.after_table && direction < 0 {
            return Some(b.previous());
        }
        // Counted Vim motions can enter a new cell before GPUI lays it out,
        // and in-row edits clear `rendered` until the next paint frame.
        // Use the displayed text so only actual cell breaks count as lines.
        if self.cell.is_some()
            && (self.layout.borrow().is_none() || self.rendered.borrow().is_none())
        {
            let display = self.word_display(b);
            let at = display.display(b.head.checked_sub(self.range.start)?);
            let before = &display.text[..at];
            let start = before.rfind('\n').map_or(0, |i| i + 1);
            let column = before[start..].chars().count();
            let target = if direction > 0 {
                at + display.text[at..].find('\n')? + 1
            } else {
                before[..start.checked_sub(1)?]
                    .rfind('\n')
                    .map_or(0, |i| i + 1)
            };
            let line = display.text[target..].split('\n').next()?;
            let offset = line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(i, _)| i);
            return Some(self.range.start + display.source(target + offset));
        }
        let caret = self.caret_bounds(b.head)?;
        let y = caret.top() + caret.size.height * (direction as f32 + 0.5);
        let bounds = self.layout.borrow().as_ref()?.bounds();
        if y < bounds.top() || y >= bounds.bottom() {
            return None;
        }
        let mut at = self.hit(point(caret.left(), y))?;
        // A hit past the right edge returns the wrap boundary. That
        // boundary now belongs to the following line, so clamp to the
        // preceding displayed grapheme on the requested line.
        if self.cell.is_some() && self.caret_bounds(at)?.top() > y {
            let rendered = self.rendered.borrow();
            let display = rendered.as_ref()?;
            let offset = display.display(at - self.range.start);
            at = self.range.start + display.source(Buffer::previous_in(&display.text, offset));
        }
        if self.caret_bounds(at).is_some_and(|next| {
            if direction < 0 {
                next.top() >= caret.top()
            } else {
                next.top() <= caret.top()
            }
        }) {
            return None;
        }
        Some(at)
    }

    pub fn caret_bounds(&self, at: usize) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let layout = layout.as_ref()?;
        Some(Bounds::new(
            caret_position(
                layout,
                self.rendered
                    .borrow()
                    .as_ref()?
                    .display(at.checked_sub(self.range.start)?),
                self.cell.is_some(),
            )?,
            size(px(2.), layout.line_height()),
        ))
    }
}

impl Tab {
    pub(super) fn live(&self) -> Option<&Live> {
        self.editor.as_ref()?.live.as_ref()
    }

    /// Word navigation (`Ctrl+Left` / `Ctrl+Right`) in Preview live editing,
    /// skipping hidden opening/closing fence lines and language labels.
    pub(super) fn word_motion(&self, back: bool) -> usize {
        let ed = self.editor.as_ref().unwrap();
        let b = &ed.buffer;
        let mut at = if back { b.word_left() } else { b.word_right() };
        if let Some(live) = ed.live.as_ref()
            && let Some(edge) = live.word_edge(b, at)
        {
            at = if back {
                b.word_left_from(edge)
            } else {
                b.word_right_from(edge)
            };
        }
        let active_closing = ed
            .live
            .as_ref()
            .filter(|l| l.code.as_ref().is_some_and(|c| c.closing.is_some()))
            .map(|l| l.ix);
        loop {
            if self.rows.is_empty() {
                break;
            }
            let line = b.row(at);
            let mut low = self.row_for_line(b, line);
            while low > 0 && self.source_line(b, low - 1) == line {
                low -= 1;
            }
            if active_closing == Some(low) {
                break;
            }
            let Some((body, code)) = self.code_body(low) else {
                break;
            };
            let next = if code.first && at < body.start {
                if back {
                    b.row(body.start)
                        .checked_sub(1)
                        .map(|r| b.word_left_from(b.lines[r]))
                } else {
                    let after = if code.missing_line {
                        b.line(b.row(body.start)).end
                    } else {
                        body.start
                    };
                    Some(b.word_right_from(after))
                }
            } else if code.last && at > body.end {
                if back {
                    let before = if code.missing_line {
                        b.row(body.start).checked_sub(1).map_or(0, |r| b.lines[r])
                    } else {
                        body.end
                    };
                    Some(b.word_left_from(before))
                } else {
                    let closing = b.row(body.end) + usize::from(!code.missing_line);
                    let after = b
                        .lines
                        .get(closing)
                        .map_or(b.text.len(), |_| b.line(closing).end);
                    Some(b.word_right_from(after))
                }
            } else {
                None
            };
            match next {
                Some(n) if n != at => at = n,
                _ => break,
            }
        }
        at
    }

    fn hit_source_offset(&self, ix: usize, h: &TextAt) -> usize {
        let range = self.text_range(ix, &h.pos.key);
        let raw = &self.editor.as_ref().unwrap().buffer.text[range.clone()];
        range.start
            + if self.code_body(ix).is_some() {
                DisplayText::code(raw).source(h.pos.offset - h.base)
            } else {
                source_offset(raw, &h.text, h.pos.offset - h.base)
            }
    }

    // A pending edit can split a block or list before the link. Rebuild
    // each visible endpoint's row path using its source line after parsing.
    pub(super) fn finish_link_drag_edit(&mut self) {
        if let Some(ed) = self.editor.as_mut() {
            ed.vim.escape(&mut ed.buffer, ed.live.as_ref());
        }
        let b = &self.editor.as_ref().unwrap().buffer;
        if !b.stale || self.rows.is_empty() {
            self.preview();
            return;
        }
        let endpoint = |pos: &Pos| {
            let hits = self.hits.borrow();
            let hit = hits.iter().find(|h| {
                h.key == pos.key && (h.base..=h.base + h.text.len()).contains(&pos.offset)
            })?;
            let ix = self.row_at(hit.layout.bounds().top());
            let path = render::row_path(&self.rows[ix]);
            let suffix = pos.key.0.strip_prefix(path.as_slice())?.to_vec();
            Some((
                self.source_line(b, ix),
                suffix,
                TextAt {
                    pos: pos.clone(),
                    text: hit.text.clone(),
                    base: hit.base,
                },
            ))
        };
        let saved = self
            .selection
            .as_ref()
            .and_then(|s| Some((endpoint(&s.anchor)?, endpoint(&s.head)?)));
        self.preview();
        self.selection = saved.and_then(|(anchor, head)| {
            if self.rows.is_empty() {
                return None;
            }
            let b = &self.editor.as_ref()?.buffer;
            let restore = |(line, suffix, hit): (usize, Vec<u32>, TextAt)| {
                let ix = self.row_for_line(b, line);
                let row = &self.rows[ix];
                let mut path = render::row_path(row);
                path.extend(suffix);
                let pieces = selection::block_pieces(&self.doc, row.block());
                let text: &str = &hit.text;
                if pieces.iter().any(|p| {
                    p.key.0 == path
                        && p.text
                            .get(hit.base..)
                            .is_some_and(|tail| tail.starts_with(text))
                }) {
                    return Some(Pos {
                        key: selection::Key(path),
                        offset: hit.pos.offset,
                    });
                }
                // A former list item may now be part of a paragraph. Its
                // rendered text survives, but its key and prefix both change.
                let mut matches = pieces.iter().flat_map(|piece| {
                    piece.text.match_indices(text).map(move |(at, _)| Pos {
                        key: piece.key.clone(),
                        offset: at + (hit.pos.offset - hit.base),
                    })
                });
                let pos = matches.next()?;
                matches.next().is_none().then_some(pos)
            };
            Some(Selection {
                anchor: restore(anchor)?,
                head: restore(head)?,
                all: false,
            })
        });
    }

    pub(super) fn is_link_at(&self, p: Point<Pixels>) -> bool {
        self.hits.borrow().iter().any(|h| {
            !h.links.is_empty()
                && h.layout.bounds().contains(&p)
                && h.layout
                    .index_for_position(p)
                    .is_ok_and(|ix| h.links.iter().any(|r| r.contains(&ix)))
        })
    }

    fn toggle_task(&mut self, ix: usize, p: Point<Pixels>, zoom: f32) -> bool {
        if self.code_body(ix).is_some() {
            return false;
        }
        let hit_x =
            px(render::CHECKBOX_GAP)..=px(render::CHECKBOX_GAP + render::CHECKBOX_SIZE * zoom);
        let line_h = px(render::BASE_SIZE * 1.6 * zoom);
        let size = px(render::CHECKBOX_SIZE * zoom);
        let inside = |r: Bounds<Pixels>| {
            let top = r.top() + (line_h - size) * 0.5;
            hit_x.contains(&(r.left() - p.x)) && (top..top + size).contains(&p.y)
        };
        let active = self.live().filter(|l| l.ix == ix);
        if let Some(live) = active {
            let bounds = live.layout.borrow().as_ref().map(|layout| layout.bounds());
            if !bounds.is_some_and(inside) {
                return false;
            }
            let range = live.range.clone();
            let b = &mut self.editor.as_mut().unwrap().buffer;
            let raw = &b.text[range.clone()];
            // Must match `live_row()`'s checkbox visibility: no quotes, no multi-line
            // rows, and the caret/selection must not sit inside the raw prefix.
            if raw.contains('\n') {
                return false;
            }
            let Some(prefix) = commands::prefix(raw) else {
                return false;
            };
            let Some(done) = prefix.task else {
                return false;
            };
            if b.selection().start.saturating_sub(range.start) < prefix.len {
                return false;
            }
            let at = range.start + prefix.len - 3;
            b.edit(at..at + 1, if done { " " } else { "x" });
            self.preview();
            return true;
        }
        let hit_key = {
            let hits = self.hits.borrow();
            hits.iter()
                .find(|hit| inside(hit.layout.bounds()))
                .map(|hit| hit.key.clone())
        };
        let Some(hit_key) = hit_key else {
            return false;
        };
        let mut tasks = Vec::new();
        collect_row_items(&self.doc, &self.rows[ix], &mut tasks, true);
        // Match the deepest task ListItem whose first block contains `hit_key`
        // (its checkbox sits beside block 0 of that item).
        let Some(ordinal) = tasks
            .iter()
            .enumerate()
            .filter(|(_, path)| {
                hit_key.0.starts_with(path.as_slice()) && hit_key.0.get(path.len()) == Some(&0)
            })
            .max_by_key(|(_, path)| path.len())
            .map(|(i, _)| i)
        else {
            return false;
        };
        let range = self.row_bytes(ix);
        let b = &mut self.editor.as_mut().unwrap().buffer;
        let first_line = b.row(range.start);
        let last_line = b.row(range.end.saturating_sub(1).max(range.start));
        let items = scan_list_lines(b, first_line, last_line, true);
        let Some(&(_, marker_end, Some(done))) = items.get(ordinal) else {
            return false;
        };
        let at = marker_end - 3;
        b.edit(at..at + 1, if done { " " } else { "x" });
        self.preview();
        true
    }

    pub(super) fn is_table_at(&self, p: Point<Pixels>) -> bool {
        let ix = self.row_at(p.y);
        self.rows
            .block_and_offset(ix)
            .is_some_and(|(block, _)| matches!(self.doc.blocks[block], Block::Table { .. }))
            && self
                .list
                .bounds_for_item(ix)
                .is_some_and(|bounds| bounds.contains(&p))
    }

    pub(super) fn row_at(&self, y: Pixels) -> usize {
        let top = self.list.logical_scroll_top().item_ix;
        (top..self.rows.len())
            .find(|&ix| self.list.bounds_for_item(ix).is_none_or(|r| r.bottom() > y))
            .unwrap_or(self.rows.len().saturating_sub(1))
    }

    // A drag over rendered text can include Markdown that isn't visible.
    // Require unambiguous endpoints before replacing a rendered selection.
    fn selected_source(&self, selection: &Selection) -> Option<Range<usize>> {
        let (start, end) = selection.ordered();
        if selection.all {
            return Some(0..self.editor.as_ref()?.buffer.text.len());
        }
        if start.key != end.key {
            let b = &self.editor.as_ref()?.buffer;
            if selection::select_all(&self.doc)
                .is_some_and(|all| all.anchor == selection.anchor && all.head == selection.head)
            {
                return Some(0..b.text.len());
            }
            let hits = self.hits.borrow();
            let endpoint = |pos: &Pos| {
                let h = hits.iter().find(|h| {
                    h.key == pos.key && (h.base..=h.base + h.text.len()).contains(&pos.offset)
                })?;
                let ix = self.row_at(h.layout.bounds().top());
                let row = self.text_range(ix, &pos.key);
                let raw = &b.text[row.clone()];
                if self.code_body(ix).is_some() {
                    return Some(row.start + DisplayText::code(raw).source(pos.offset - h.base));
                }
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
        let ix = self.row_at(hit.layout.bounds().top());
        let range = self.text_range(ix, &hit.key);
        let raw = &self.editor.as_ref()?.buffer.text[range.clone()];
        let local = start.offset - hit.base..end.offset - hit.base;
        if self.code_body(ix).is_some() {
            let display = DisplayText::code(raw);
            return Some(
                range.start + display.source(local.start)..range.start + display.source(local.end),
            );
        }
        let selected = hit.text.get(local.clone())?;
        if !commands::quote_prefix(raw).is_empty() {
            let display = DisplayText::new(raw, &markdown::edit_spans(raw), None, 0);
            if display.text == hit.text.as_ref() {
                let from = display.source(local.start);
                // A closing inline marker can follow the selected word.
                // Replace only the exact visible bytes at this occurrence.
                if raw[from..].starts_with(selected) {
                    let at = range.start + from;
                    return Some(at..at + selected.len());
                }
            }
        }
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
        if let Some(l) = self.live().filter(|l| l.ix == ix && !l.trailing) {
            return l.range.clone();
        }
        if let Some((range, _)) = self.code_body(ix) {
            return range;
        }
        let span = self.span(b, ix);
        b.lines[span.start]..b.line(span.end - 1).end
    }

    // Nested items share one virtual row. Match their document paths in
    // reading order, so identical labels never resolve to the first item.
    pub(super) fn list_lines(&self, ix: usize) -> Vec<(Vec<u32>, usize)> {
        if ix >= self.rows.len() || !matches!(self.rows[ix], crate::rows::Row::ListItem { .. }) {
            return Vec::new();
        }
        let b = &self.editor.as_ref().unwrap().buffer;
        let range = self.row_bytes(ix);
        let first = b.row(range.start);
        let last = b.row(range.end.saturating_sub(1).max(range.start));
        if first == last {
            return Vec::new();
        }
        let mut paths = Vec::new();
        collect_row_items(&self.doc, &self.rows[ix], &mut paths, false);
        let lines = scan_list_lines(b, first, last, false)
            .into_iter()
            .map(|(row, _, _)| row);
        paths.into_iter().zip(lines).collect()
    }

    fn text_range(&self, ix: usize, key: &selection::Key) -> Range<usize> {
        let b = &self.editor.as_ref().unwrap().buffer;
        if let Some(cell) = self.table(ix)
            && let Some(&col) = key.0.last()
            && let Some(range) = cell.ranges(b).get(col as usize)
        {
            return range.clone();
        }
        let items = self.list_lines(ix);
        if let Some(pos) = items.iter().position(|(path, _)| {
            key.0.len() == path.len() + 1 && key.0.starts_with(path) && key.0.last() == Some(&0)
        }) {
            let start = b.lines[items[pos].1];
            let end = items
                .get(pos + 1)
                .map_or_else(|| self.row_bytes(ix).end, |&(_, next)| b.line(next - 1).end);
            return start..end;
        }
        self.row_bytes(ix)
    }

    // Returns `(has_rule, ends_with_rule)` for a virtual row.
    fn row_rule_flags(&self, ix: usize) -> (bool, bool) {
        use crate::rows::Row;
        // Nested quotes can share one virtual row with several paragraphs.
        fn contains_rule(block: &Block) -> bool {
            match block {
                Block::Rule => true,
                Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
                    blocks.iter().any(contains_rule)
                }
                Block::List { items, .. } => items
                    .iter()
                    .any(|item| item.blocks.iter().any(contains_rule)),
                _ => false,
            }
        }
        fn ends_with_rule(block: &Block) -> bool {
            match block {
                Block::Rule => true,
                Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
                    blocks.last().is_some_and(ends_with_rule)
                }
                Block::List { items, .. } => items
                    .last()
                    .and_then(|item| item.blocks.last())
                    .is_some_and(ends_with_rule),
                _ => false,
            }
        }
        let Some((block, _)) = self.rows.block_and_offset(ix) else {
            return (false, false);
        };
        match (&self.rows[ix], &self.doc.blocks[block]) {
            (Row::QuoteBlock { child, .. }, Block::Quote { blocks, .. }) => {
                let child = &blocks[*child];
                (contains_rule(child), ends_with_rule(child))
            }
            (Row::ListItem { item, .. }, Block::List { items, .. }) => {
                let blocks = &items[*item].blocks;
                (
                    blocks.iter().any(contains_rule),
                    blocks.last().is_some_and(ends_with_rule),
                )
            }
            (Row::Block(_), block) => (contains_rule(block), ends_with_rule(block)),
            _ => (false, false),
        }
    }

    pub(super) fn activate(&mut self, at: usize, reveal: bool) {
        self.activate_row(at, reveal, false, false);
    }

    fn activate_row(&mut self, at: usize, reveal: bool, edited: bool, past_end: bool) {
        let was_after = matches!(
            self.editor.as_ref().and_then(|e| e.buffer.virtual_line),
            Some(VirtualLine::AfterFence(_))
        );
        self.preview();
        let b = &self.editor.as_ref().unwrap().buffer;
        let line = b.row(at);
        let mut low = self.row_for_line(b, line);
        while low > 0 && self.source_line(b, low - 1) == line {
            low -= 1;
        }
        let body = self.code_body(low);
        let table = self.table(low);
        let span = self.span(b, low);
        let after_fence = !edited
            && at == b.text.len()
            && line < span.end
            && (body.as_ref().is_some_and(|(range, _)| at > range.end)
                || (table.is_some() && (past_end || was_after)));
        let trailing = after_fence
            || (!self.rows.is_empty()
                && line >= span.end
                && body.as_ref().is_none_or(|(range, _)| at > range.end));
        let mut code = None;
        let mut at = at;
        let mut cell = table.filter(|_| !trailing);
        let range = if let Some(cell) = &mut cell {
            let range = cell.locate(b, at);
            at = at.clamp(range.start, range.end);
            range
        } else if after_fence {
            at..at
        } else if trailing {
            b.lines[span.end]..b.line(line).end
        } else if let Some((mut body, mut c)) = body {
            c.refresh(&b.text[body.clone()]);
            if edited && at > body.end && at > b.lines[line] {
                // The reparse has already released the rows below. Retain the
                // source caret on the delimiter so Enter starts prose below it.
                c.closing = Some(b.lines[line]);
                c.missing_line = false;
                body.end = b.line(line).end;
            }
            at = at.clamp(body.start, body.end);
            code = Some(c);
            body
        } else {
            let row = self.row_bytes(low);
            row.start.min(b.lines[line])..row.end.max(b.line(line).end)
        };
        let (has_rule, ends_with_rule) = if trailing {
            (false, false)
        } else {
            self.row_rule_flags(low)
        };
        let ed = self.editor.as_mut().unwrap();
        ed.buffer.virtual_line = if after_fence {
            Some(VirtualLine::AfterFence(at))
        } else if code.as_ref().is_some_and(|c| c.missing_line) {
            Some(VirtualLine::EmptyBody(at))
        } else {
            None
        };
        ed.buffer.goto(at, false);
        ed.buffer.last_change = None;
        ed.last_preview = None;
        ed.resume_preview = None;
        ed.live = Some(Live {
            ix: low,
            grid: None,
            cell,
            after_fence,
            after_table: after_fence && table.is_some(),
            has_rule,
            ends_with_rule,
            original_end: range.end,
            suffix: ed.buffer.text.len() - range.end,
            spans: if code.is_some() {
                vec![]
            } else {
                markdown::edit_spans(&ed.buffer.text[range.clone()])
            },
            code,
            trailing,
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
        let edited = b.last_change.is_some();
        if let Some((old, lines_changed)) = b.last_change.take() {
            outside = old.start < live.range.start || old.end > live.range.end;
            if !outside {
                let unchanged_tail = live.range.end - old.end;
                live.range.end = b.text.len() - live.suffix;
                live.rendered.take();
                let raw = &b.text[live.range.clone()];
                if let Some(code) = &mut live.code {
                    outside = code.missing_line
                        || code.closing.is_some()
                        || (lines_changed && (!code.first || !code.last))
                        || code::possible_closer(b, old.start..live.range.end - unchanged_tail);
                    if !outside {
                        code.refresh(raw)
                    }
                } else if live.cell.is_some() {
                    outside = lines_changed;
                    live.spans = markdown::edit_spans(raw);
                } else {
                    live.spans = markdown::edit_spans(raw);
                    // Keep a single soft break in the same paragraph. Moving it
                    // into a separate row would add then remove block padding
                    // between pressing Enter and typing the next character.
                    let soft_break = lines_changed
                        && old.is_empty()
                        && b.text
                            .get(old.start..b.head)
                            .is_some_and(|s| matches!(s, "\n" | "\r\n"))
                        && b.head == live.range.end
                        && !raw[..old.start - live.range.start].ends_with('\n')
                        && self
                            .rows
                            .block_and_offset(live.ix)
                            .is_none_or(|(block, _)| {
                                matches!(self.doc.blocks[block], Block::Paragraph(_))
                            })
                        && !raw.trim_start().starts_with(['#', '~', '`', '>']);
                    // Split off a newly completed divider without waiting
                    // for focus to move. Rejoin the text if it is undone.
                    let line = &b.text[b.line(b.row(old.start))];
                    outside = live.trailing
                        || (lines_changed && !soft_break)
                        || raw.is_empty()
                        || live.has_rule
                        || possible_rule(line);
                    if raw.contains('\n')
                        && (commands::prefix(&b.text[b.line(b.row(b.head))]).is_some()
                            || inline::atx_heading(&b.text[b.line(b.row(b.head))]).is_some())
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
        }
        if let Some(start) = live.code.as_ref().and_then(|c| c.closing) {
            outside |= b.head < start;
        }
        if live.cell.is_some() && b.virtual_line.is_some() {
            outside = true;
        }
        // Keep the selection in source bytes when the caret crosses a row.
        // An unedited virtual line shares its offset with the preceding pipe
        // or closing fence, so don't anchor a selection there.
        let anchor = (b.anchor != b.head && !(live.after_fence && !edited)).then_some(b.anchor);
        if outside || b.head < live.range.start || b.head > live.range.end {
            let at = b.head;
            self.activate_row(at, true, edited, false);
            if let Some(anchor) = anchor {
                self.editor.as_mut().unwrap().buffer.anchor = anchor;
            }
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
            if let Some(mut cell) = self.table(ix) {
                let range = cell.locate(b, at);
                path.push(cell.col as u32);
                let cell_raw = &b.text[range.clone()];
                let display = DisplayText::cell(cell_raw, &markdown::edit_spans(cell_raw), None);
                return Pos {
                    key: selection::Key(path),
                    offset: display.display(at.saturating_sub(range.start).min(cell_raw.len())),
                };
            }
            if matches!(self.rows[ix], crate::rows::Row::ListItem { .. })
                || matches!(
                    self.rows[ix],
                    crate::rows::Row::Block(block)
                        if matches!(
                            self.doc.blocks[block],
                            Block::Quote { .. } | Block::Footnote { .. }
                        )
                )
            {
                path.push(0);
            }
            if self.code_body(ix).is_some() {
                let base = match self.rows[ix] {
                    crate::rows::Row::CodeChunk { start, .. } => start,
                    _ => 0,
                };
                return Pos {
                    key: selection::Key(path),
                    offset: base
                        + DisplayText::code(raw)
                            .display(at.saturating_sub(row.start).min(raw.len())),
                };
            }
            let prefix = rendered_prefix(raw);
            let display = DisplayText::new(raw, &markdown::edit_spans(raw), None, prefix);
            Pos {
                key: selection::Key(path),
                offset: display.display(at.saturating_sub(row.start).min(raw.len())),
            }
        };
        if self.rows.is_empty() {
            return None;
        }
        Some(Selection {
            anchor: position(b.anchor),
            head: position(b.head),
            all: false,
        })
    }

    pub(super) fn live_row(&self) -> Option<LiveRow> {
        let live = self.live()?;
        if live.grid.is_some() {
            return None;
        }
        let b = &self.editor.as_ref()?.buffer;
        live.layout.take();
        let start = live.range.start;
        let raw = &b.text[live.range.clone()];
        let vim = &self.editor.as_ref()?.vim;
        let sel = b.selection();
        let local = sel.start.saturating_sub(start).min(raw.len())
            ..sel.end.saturating_sub(start).min(raw.len());
        let marker = commands::prefix(raw)
            .filter(|_| live.code.is_none() && live.cell.is_none())
            .filter(|p| !raw.contains('\n') && local.start >= p.len);
        let prefix = marker.as_ref().map_or(0, |p| p.len);
        let focus = (!vim.visual()).then_some(local);
        let display = Rc::new(if live.code.is_some() {
            DisplayText::code(raw)
        } else if live.cell.is_some() {
            DisplayText::cell(raw, &live.spans, focus)
        } else {
            DisplayText::new(raw, &live.spans, focus, prefix)
        });
        live.rendered.replace(Some(display.clone()));
        let mut text = display.text.clone();
        text.push(' ');
        let heading = (!raw.contains('\n'))
            .then(|| super::inline::atx_heading(raw))
            .flatten()
            .map(|(_, hashes)| hashes as u8);
        Some(LiveRow {
            ix: live.ix,
            original_range: live.range.start..live.original_end,
            cell: live.cell,
            heading,
            // The overlay extends from the end of the displayed row.
            rule: live.ends_with_rule && raw.rsplit('\n').next().is_some_and(possible_rule),
            code: live.code.clone(),
            trailing: live.trailing,
            marker: marker.map(|p| (p.marker.to_owned(), p.task, p.indent.len())),
            compact: matches!(
                self.rows
                    .block_and_offset(live.ix)
                    .map(|_| &self.rows[live.ix]),
                Some(crate::rows::Row::ListItem { last: false, .. })
            ),
            text: text.into(),
            caret: display.display(b.head - start),
            selections: vim.display_ranges(b, live.range.clone(), &display),
            display,
            layout: live.layout.clone(),
            reveal: live.reveal.clone(),
            list: self.list.clone(),
        })
    }
}

pub(super) struct LiveRow {
    pub ix: usize,
    pub original_range: Range<usize>,
    pub cell: Option<table::Cell>,
    pub trailing: bool,
    code: Option<code::Code>,
    pub(super) heading: Option<u8>,
    pub(super) rule: bool,
    display: Rc<DisplayText>,
    compact: bool,
    marker: Option<(String, Option<bool>, usize)>,
    pub(super) text: SharedString,
    caret: usize,
    selections: Vec<Range<usize>>,
    layout: Rc<RefCell<Option<TextLayout>>>,
    reveal: Rc<std::cell::Cell<bool>>,
    list: ListState,
}

impl LiveRow {
    pub(super) fn highlights(&self, theme: Theme) -> Vec<(Range<usize>, HighlightStyle)> {
        if self.selections.len() <= 1 {
            return self
                .display
                .highlights(theme, self.selections.first().cloned().unwrap_or_default());
        }
        gpui::combine_highlights(
            self.display.highlights(theme, 0..0),
            self.selections.iter().cloned().map(|r| {
                (
                    r,
                    HighlightStyle {
                        background_color: Some(theme.selection),
                        ..Default::default()
                    },
                )
            }),
        )
        .collect()
    }

    pub fn render(&self, rcx: &RenderCx) -> AnyElement {
        let theme = rcx.theme;
        let text = StyledText::new(self.text.clone());
        let text = if let Some(code) = &self.code {
            let runs = render::code_runs(&self.text, &code.tokens, rcx);
            text.with_runs(self.selections.iter().fold(runs, |runs, sel| {
                render::highlight_runs(runs, sel.clone(), theme.selection)
            }))
        } else {
            text.with_highlights(self.highlights(theme))
        };
        let layout = text.layout().clone();
        let slot = self.layout.clone();
        let reveal = self.reveal.clone();
        let list = self.list.clone();
        let caret = self.caret;
        let cell = self.cell.is_some();
        let selected = !self.selections.is_empty();
        let display = self.display.clone();
        let rule = self.rule;
        let overlay = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if rule && let Some(end) = layout.position_for_index(display.text.len()) {
                    let x = end.x + px(8.);
                    if x < bounds.right() {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(x, end.y + layout.line_height() * 0.5),
                                size(bounds.right() - x, px(2.)),
                            ),
                            theme.border,
                        ));
                    }
                }
                for &(start, end) in &display.bars {
                    if let (Some(a), Some(z)) = (
                        layout.position_for_index(start),
                        layout.position_for_index(end),
                    ) {
                        window.paint_quad(fill(
                            Bounds::new(a, size(px(2.), z.y - a.y + layout.line_height())),
                            theme.accent,
                        ));
                    }
                }
                if let Some(p) = caret_position(&layout, caret, cell) {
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
        if let Some(code) = &self.code {
            let inner = div()
                .relative()
                .cursor_text()
                .whitespace_nowrap()
                .child(text)
                .child(overlay)
                .into_any_element();
            let scroll = rcx.code_scroll.borrow();
            let frame = render::code_frame(
                &code.lang,
                code.first,
                code.last,
                scroll.get(&code.block),
                None,
                rcx,
                ("live-code", self.ix).into(),
                inner,
            );
            return render::row_frame(
                self.ix,
                if code.last {
                    render::RowPad::Block
                } else {
                    render::RowPad::None
                },
                frame.into_any_element(),
            );
        }
        if let Some(cell) = self.cell {
            return div()
                .relative()
                .w_full()
                .min_w_0()
                .cursor_text()
                .when(cell.row == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(text)
                .child(overlay)
                .into_any_element();
        }
        let mut body = div()
            .relative()
            .w_full()
            .min_w_0()
            .cursor_text()
            .when_some(self.heading, |d, level| {
                let (scale, weight) = render::heading_style(level);
                d.text_size(px(render::BASE_SIZE * scale * rcx.zoom))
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
                Some(done) => render::checkbox(*done, &theme, rcx.zoom),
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
                        .min_w(px(18. * rcx.zoom))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(bullet),
                )
                .child(body.flex_1());
        }
        render::row_frame(
            self.ix + usize::from(self.trailing),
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
    pub(crate) fn visual_ranges(&self, ix: usize, key: &selection::Key) -> Vec<Range<usize>> {
        let Some(tab) = self.tabs.active() else {
            return vec![];
        };
        let Some(ed) = tab.editor.as_ref().filter(|e| e.vim.visual()) else {
            return vec![];
        };
        let range = tab.text_range(ix, key);
        let raw = &ed.buffer.text[range.clone()];
        let display = if tab.code_body(ix).is_some() {
            DisplayText::code(raw)
        } else if tab.table(ix).is_some() {
            DisplayText::cell(raw, &markdown::edit_spans(raw), None)
        } else {
            let prefix = rendered_prefix(raw);
            DisplayText::new(raw, &markdown::edit_spans(raw), None, prefix)
        };
        ed.vim.display_ranges(&ed.buffer, range, &display)
    }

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
        } else if ed.same_resume(top) || ed.same_preview(top) {
            ed.buffer.head..ed.buffer.head
        } else {
            let at = tab.row_bytes(top.item_ix).start;
            at..at
        };
        tab.activate(range.start, true);
        if !range.is_empty() {
            let b = &mut tab.editor.as_mut().unwrap().buffer;
            b.goto(range.start, false);
            b.goto(range.end, true);
        }
        tab.selection = None;
        tab.motion.stop();
        cx.notify();
    }

    pub(super) fn live_click(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        self.place_live_caret(e, cx);
        if let Some(ed) = self.tabs.active_mut().and_then(|t| t.editor.as_mut()) {
            ed.vim.reset_insert(&ed.buffer);
        }
        self.share_primary(cx);
    }

    fn place_live_caret(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        self.editor_drag = None;
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let tab_id = tab.id;
        let allow_drag = (e.button == MouseButton::Left && e.click_count <= 1).then_some(tab_id);
        let zoom = self.zoom_factor();
        let ix = tab.row_at(e.position.y);
        let hit = text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position);
        let past_end = tab
            .list
            .bounds_for_item(ix)
            .is_some_and(|bounds| e.position.y >= bounds.bottom());
        let gutter = if self.vim_enabled() && tab.editor.is_some() {
            vim::PREVIEW_GUTTER
        } else {
            0.
        };
        let tab = self.tabs.active_mut().unwrap();
        if !tab.ensure_editor() {
            cx.notify();
            return;
        }
        if tab.sync_stale() {
            cx.notify();
            return;
        }
        let ed = tab.editor.as_mut().unwrap();
        ed.vim.cancel_transient(&ed.buffer);
        tab.selection = None;
        self.selecting = None;
        if past_end {
            let end = tab.editor.as_ref().unwrap().buffer.text.len();
            tab.activate_row(end, true, false, true);
            cx.notify();
            return;
        }
        if let Some(cell) = tab.table(ix)
            && let Some(bounds) = tab.list.bounds_for_item(ix)
        {
            let col = cell.column(
                bounds,
                e.position.x,
                render::table_width(&tab.doc.blocks[tab.rows[ix].block()], zoom),
                gutter,
            );
            let mut target = cell;
            target.col = col;
            if e.modifiers.shift && tab.extend_grid(target) {
                self.editor_drag = allow_drag;
                cx.notify();
                return;
            }
            if e.button == MouseButton::Right
                && tab
                    .live()
                    .and_then(|l| l.grid)
                    .is_some_and(|g| g.contains(target))
            {
                cx.notify();
                return;
            }
            if let Some(l) = tab
                .live()
                .filter(|l| l.grid.is_none() && l.ix == ix && l.cell.is_some_and(|c| c.col == col))
            {
                if let Some(at) = l.hit(e.position) {
                    let ed = tab.editor.as_mut().unwrap();
                    let sel = ed.buffer.selection();
                    if e.button != MouseButton::Right
                        || sel.is_empty()
                        || at < sel.start
                        || at > sel.end
                    {
                        ed.select_at(at, e);
                    }
                }
            } else if let Some(range) =
                cell.ensure_col(&mut tab.editor.as_mut().unwrap().buffer, col)
            {
                let ed = tab.editor.as_ref().unwrap();
                let raw = &ed.buffer.text[range.clone()];
                let offset = hit
                    .filter(|h| h.pos.key.0.last() == Some(&(col as u32)))
                    .map_or(0, |h| {
                        DisplayText::cell(raw, &markdown::edit_spans(raw), None)
                            .source(h.pos.offset)
                    });
                tab.activate(range.start + selection::floor_boundary(raw, offset), false);
            }
            self.editor_drag = allow_drag;
            cx.notify();
            return;
        }
        if tab.toggle_task(ix, e.position, zoom) {
            cx.notify();
            return;
        }
        if tab.live().is_some_and(|l| {
            l.ix == ix
                && (!l.trailing
                    || l.layout
                        .borrow()
                        .as_ref()
                        .is_some_and(|layout| e.position.y >= layout.bounds().top()))
        }) {
            let ed = tab.editor.as_mut().unwrap();
            if let Some(at) = ed.live.as_ref().unwrap().hit(e.position) {
                ed.select_at(at, e);
            }
        } else {
            if tab.live().is_none() {
                tab.preview();
            }
            let ix = ix.min(tab.rows.len().saturating_sub(1));
            let at = hit
                .as_ref()
                .map_or_else(|| tab.row_bytes(ix).start, |h| tab.hit_source_offset(ix, h));
            let anchor = tab.editor.as_ref().unwrap().buffer.anchor;
            tab.activate(at, false);
            if e.modifiers.shift {
                tab.editor.as_mut().unwrap().buffer.anchor = anchor;
                tab.selection = tab.rendered_selection();
            }
        }
        self.editor_drag = allow_drag;
        cx.notify();
    }

    pub(super) fn live_drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.dragging()
            || self.thumb_drag.is_some()
            || self.selecting.is_some()
            || self.editor_drag.is_none()
        {
            return;
        }
        let vim = self.vim_enabled();
        let zoom = self.zoom_factor();
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if self.editor_drag != Some(tab.id) {
            self.editor_drag = None;
            return;
        }
        if tab.drag_grid(e.position, vim, zoom) {
            self.live_drag_tab = Some(tab.id);
            cx.notify();
            return;
        }
        let Some(live) = tab.live() else { return };
        let ix = tab.row_at(e.position.y);
        let at = if ix == live.ix {
            live.hit(e.position)
        } else {
            text_at(&tab.hits.borrow(), tab.list.viewport_bounds(), e.position)
                .map(|h| tab.hit_source_offset(ix, &h))
        };
        if let Some(at) = at {
            self.live_drag_tab = Some(tab.id);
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
                if let Some((list, dy)) = view.read(cx).find_scroll() {
                    window.defer(cx, move |window, _| {
                        list.scroll_by(dy);
                        window.refresh();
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
    let at = selection::floor_boundary(visible, at);
    if let Some(start) = raw.find(visible) {
        return start + at;
    }
    let rendered = DisplayText::new(raw, &markdown::edit_spans(raw), None, 0);
    if let Some(start) = rendered.text.find(visible) {
        return rendered.source(start + at);
    }
    let body_start = rendered.display(rendered_prefix(raw));
    let hay = &rendered.text[body_start..];
    let prefix = selection::floor_boundary(
        visible,
        visible
            .bytes()
            .zip(hay.bytes())
            .take_while(|(a, b)| a == b)
            .count(),
    );
    if at <= prefix {
        return rendered.source(body_start + at);
    }
    let v_rem = &visible[prefix..];
    let h_rem = &hay[prefix..];
    let mut suffix = v_rem
        .bytes()
        .rev()
        .zip(h_rem.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while suffix > 0
        && (!visible.is_char_boundary(visible.len() - suffix)
            || !hay.is_char_boundary(hay.len() - suffix))
    {
        suffix -= 1;
    }
    let v_end = visible.len() - suffix;
    let h_end = hay.len() - suffix;
    if at >= v_end {
        return rendered.source(body_start + h_end + (at - v_end));
    }
    let v_mid = &visible[prefix..v_end];
    let h_mid = &hay[prefix..h_end];
    let mid_at = at - prefix;
    let est = if v_mid.is_empty() {
        0
    } else {
        mid_at.saturating_mul(h_mid.len()) / v_mid.len()
    };
    let nearest = |needle: &str, delta: usize| {
        if needle.is_empty() {
            return None;
        }
        h_mid
            .match_indices(needle)
            .map(|(i, _)| i + delta)
            .min_by_key(|&pos| pos.abs_diff(est))
    };
    let word = selection::word_at(v_mid, mid_at);
    let mut best = None;
    for radius in [16usize, 8, 4, 0] {
        let l = selection::floor_boundary(v_mid, word.start.saturating_sub(radius));
        let r = selection::floor_boundary(v_mid, (word.end + radius).min(v_mid.len()));
        if let Some(pos) = nearest(&v_mid[l..r], mid_at.saturating_sub(l))
            .or_else(|| nearest(&v_mid[l..mid_at], mid_at - l))
            .or_else(|| nearest(&v_mid[mid_at..r], 0))
        {
            best = Some(pos);
            break;
        }
    }
    let disp = body_start + prefix + best.unwrap_or_else(|| selection::floor_boundary(h_mid, est));
    rendered.source(disp)
}

pub(super) fn rendered_prefix(raw: &str) -> usize {
    let quote = commands::quote_prefix(raw).len();
    let rest = &raw[quote..];
    let body = rest.strip_prefix('\u{feff}').unwrap_or(rest);
    let bom = rest.len() - body.len();
    let extra = if let Some(p) = commands::prefix(rest) {
        p.len
    } else if body.starts_with("[^")
        && let Some(colon) = body.find("]:")
    {
        let ws = body[colon + 2..]
            .bytes()
            .take_while(|&b| matches!(b, b' ' | b'\t'))
            .count();
        bom + colon + 2 + ws
    } else if let Some((bom, hashes)) = super::inline::atx_heading(rest) {
        let ws = rest[bom + hashes..]
            .bytes()
            .take_while(|&b| matches!(b, b' ' | b'\t'))
            .count();
        bom + hashes + ws
    } else {
        bom
    };
    quote + extra
}

fn scan_list_lines(
    b: &Buffer,
    first: usize,
    last: usize,
    tasks_only: bool,
) -> Vec<(usize, usize, Option<bool>)> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for row in first..=last {
        let line = b.line(row);
        let raw = &b.text[line.clone()];
        let quote = commands::quote_prefix(raw);
        let body = &raw[quote.len()..];
        let trimmed = body.trim_start();
        if let Some((ch, len)) = fence {
            let n = trimmed.bytes().take_while(|&c| c == ch).count();
            if n >= len && trimmed[n..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(&ch) = trimmed
            .as_bytes()
            .first()
            .filter(|c| matches!(c, b'`' | b'~'))
        {
            let n = trimmed.bytes().take_while(|&c| c == ch).count();
            if n >= 3 && (ch == b'~' || !trimmed[n..].contains('`')) {
                fence = Some((ch, n));
                continue;
            }
        }
        if let Some(prefix) = commands::prefix(body)
            && (!tasks_only || prefix.task.is_some())
        {
            out.push((row, line.start + quote.len() + prefix.len, prefix.task));
        }
    }
    out
}

fn collect_row_items(
    doc: &Document,
    row: &crate::rows::Row,
    out: &mut Vec<Vec<u32>>,
    tasks_only: bool,
) {
    let mut path = render::row_path(row);
    match *row {
        crate::rows::Row::Block(block) => {
            collect_block_items(&doc.blocks[block], &mut path, out, tasks_only)
        }
        crate::rows::Row::ListItem { block, item, .. } => {
            if let Block::List { items, .. } = &doc.blocks[block] {
                collect_item_paths(&items[item], &mut path, out, tasks_only);
            }
        }
        crate::rows::Row::QuoteBlock { block, child, .. } => {
            if let Block::Quote { blocks, .. } = &doc.blocks[block] {
                collect_block_items(&blocks[child], &mut path, out, tasks_only);
            }
        }
        _ => {}
    }
}

fn collect_block_items(
    block: &Block,
    path: &mut Vec<u32>,
    out: &mut Vec<Vec<u32>>,
    tasks_only: bool,
) {
    match block {
        Block::List { items, .. } => {
            for (i, item) in items.iter().enumerate() {
                path.push(i as u32);
                collect_item_paths(item, path, out, tasks_only);
                path.pop();
            }
        }
        Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => {
            for (j, child) in blocks.iter().enumerate() {
                path.push(j as u32);
                collect_block_items(child, path, out, tasks_only);
                path.pop();
            }
        }
        _ => {}
    }
}

fn collect_item_paths(
    item: &crate::markdown::ListItem,
    path: &mut Vec<u32>,
    out: &mut Vec<Vec<u32>>,
    tasks_only: bool,
) {
    if !tasks_only || item.checked.is_some() {
        out.push(path.clone());
    }
    for (j, child) in item.blocks.iter().enumerate() {
        path.push(j as u32);
        collect_block_items(child, path, out, tasks_only);
        path.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::{possible_rule, source_offset};

    #[test]
    fn source_offset_maps_clicks_around_math_footnotes_escapes_and_entities() {
        // Repeated word and trailing space after inline math.
        let raw = "the formula $x^2$ shows the result clearly.";
        let vis = "the formula x² shows the result clearly.";
        assert_eq!(
            source_offset(raw, vis, vis.rfind("the").unwrap()),
            raw.rfind("the").unwrap()
        );
        assert_eq!(
            source_offset(raw, vis, vis.rfind(' ').unwrap()),
            raw.rfind(' ').unwrap()
        );
        // Between two inline math spans with repeated words.
        let raw = "the $a^2$ shows the result $b^2$ the end";
        let vis = "the a² shows the result b² the end";
        let mid_the = vis.find("shows the").unwrap() + 6;
        assert_eq!(
            source_offset(raw, vis, mid_the),
            raw.find("shows the").unwrap() + 6
        );
        // Footnote reference, escaped punctuation, and HTML entity.
        for (raw, vis, needle) in [
            (
                "the first[^1] and the second.",
                "the first[1] and the second.",
                "the second",
            ),
            (
                "the \\*star\\* and the end.",
                "the *star* and the end.",
                "the end",
            ),
            (
                "the A &amp; B and the end.",
                "the A & B and the end.",
                "the end",
            ),
        ] {
            assert_eq!(
                source_offset(raw, vis, vis.find(needle).unwrap()),
                raw.find(needle).unwrap(),
                "{raw}"
            );
        }
    }

    #[test]
    fn possible_rule_matches_supported_dividers_and_rejects_non_dividers() {
        for valid in [
            "---",
            "----",
            "***",
            "___",
            "\u{feff}---",
            "- - -",
            "* * * ",
            "> ---",
            "> > ___",
            "    > ---",
            "\t> ***",
            "[^a]: ---",
            "[^note]: > ***",
            "- ***",
            "+ ---",
            "* ___",
            "-\t***",
            "1. ---",
            "1)\t___",
            "> -\t***",
        ] {
            assert!(possible_rule(valid), "expected possible_rule({valid:?})");
        }
        for invalid in [
            "",
            "--",
            "---x",
            "---a-",
            "> >",
            "> - -",
            "[^a]:",
            "[^a]: --",
            ". ---",
            "a. ---",
            "- [x] ---",
            "> - [ ] ***",
            "hello ---",
        ] {
            assert!(
                !possible_rule(invalid),
                "expected !possible_rule({invalid:?})"
            );
        }
    }
}
