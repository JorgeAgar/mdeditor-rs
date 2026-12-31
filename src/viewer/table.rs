//! Source positions for editing one cell of a virtualized top-level table.
pub(super) mod grid;
use super::{
    buffer::Buffer,
    inline::{DisplayText, cell_br_ranges},
    *,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Cell {
    first: usize,
    last: usize,
    cols: usize,
    pub row: usize,
    pub col: usize,
}

pub(super) fn horizontal(bounds: Bounds<Pixels>, max_width: f32, gutter: f32) -> (f32, f32) {
    let left_edge = f32::from(bounds.origin.x) + gutter;
    let avail = (f32::from(bounds.size.width) - gutter).max(1.);
    let width = (avail.min(render::CONTENT_MAX_WIDTH) - 64.).max(1.);
    (left_edge + (avail - width) / 2., width.min(max_width))
}

impl Tab {
    pub(super) fn table(&self, ix: usize) -> Option<Cell> {
        let (block, row) = self.rows.block_and_offset(ix)?;
        let Block::Table { header, rows, .. } = &self.doc.blocks[block] else {
            return None;
        };
        let b = &self.editor.as_ref()?.buffer;
        let first = self.source_line(b, ix - row);
        let last = rows.len();
        if first + last + 1 >= b.lines.len() {
            return None;
        }
        Some(Cell {
            first,
            last,
            cols: header.len(),
            row,
            col: 0,
        })
    }
}

impl Cell {
    fn line(self) -> usize {
        self.first + self.row + usize::from(self.row != 0)
    }

    pub(super) fn first_line(self) -> usize {
        self.first
    }

    pub(super) fn last_line(self) -> usize {
        self.first + self.last + 1
    }

    pub fn ranges(self, b: &Buffer) -> Vec<Range<usize>> {
        let line = b.line(self.line());
        markdown::table_cells(&b.text[line.clone()])
            .into_iter()
            .map(|r| line.start + r.start..line.start + r.end)
            .take(self.cols)
            .collect()
    }

    // Word motions skip missing cells without materializing them.
    pub(super) fn adjacent_text(mut self, b: &Buffer, back: bool) -> Option<Range<usize>> {
        loop {
            let mut ranges = self.ranges(b).into_iter().filter(|r| !r.is_empty());
            if back {
                if let Some(r) = ranges.rfind(|r| r.end < b.head) {
                    return Some(r);
                }
                self.row = self.row.checked_sub(1)?;
            } else {
                if let Some(r) = ranges.find(|r| r.start > b.head) {
                    return Some(r);
                }
                if self.row == self.last {
                    return None;
                }
                self.row += 1;
            }
        }
    }

    pub fn ensure_col(self, b: &mut Buffer, col: usize) -> Option<Range<usize>> {
        if col >= self.cols {
            return None;
        }
        let ranges = self.ranges(b);
        if let Some(r) = ranges.get(col) {
            return Some(r.clone());
        }
        let line = b.line(self.line());
        let raw = &b.text[line.clone()];
        let missing = self.cols - ranges.len();
        let trimmed = raw.trim_end();
        let mut suffix = String::new();
        let escaped_pipe = trimmed.ends_with('|')
            && trimmed[..trimmed.len() - 1]
                .bytes()
                .rev()
                .take_while(|&b| b == b'\\')
                .count()
                % 2
                == 1;
        if !trimmed.ends_with('|') || escaped_pipe {
            suffix.push_str(" |");
        }
        for _ in 0..missing {
            suffix.push_str("  |");
        }
        let insert_at = line.start + trimmed.len();
        b.edit(insert_at..line.end, &suffix);
        self.ranges(b).get(col).cloned()
    }

    pub fn locate(&mut self, b: &Buffer, at: usize) -> Range<usize> {
        let ranges = self.ranges(b);
        self.col = ranges.iter().rposition(|r| r.start <= at).unwrap_or(0);
        ranges.get(self.col).cloned().unwrap_or(at..at)
    }

    pub fn column(self, bounds: Bounds<Pixels>, x: Pixels, max_width: f32, gutter: f32) -> usize {
        let (left, width) = horizontal(bounds, max_width, gutter);
        (((f32::from(x) - left) / width * self.cols as f32) as usize).min(self.cols - 1)
    }

    // One displayed character may occupy several Markdown bytes.
    fn token(b: &Buffer, range: &Range<usize>, back: bool) -> Option<Range<usize>> {
        Self::token_at(b, range, b.head, back)
    }

    fn token_at(b: &Buffer, range: &Range<usize>, at: usize, back: bool) -> Option<Range<usize>> {
        let raw = &b.text[range.clone()];
        let local = at.saturating_sub(range.start).min(raw.len());
        let spans = markdown::edit_spans(raw);
        for br in cell_br_ranges(raw, &spans) {
            if back && br.end == local {
                return Some(range.start + br.start..range.start + br.end);
            }
            if !back && br.start == local {
                return Some(range.start + br.start..range.start + br.end);
            }
        }
        if back && raw[..local].ends_with(r"\|") {
            return Some(range.start + local - 2..range.start + local);
        }
        if !back && raw[local..].starts_with(r"\|") {
            return Some(range.start + local..range.start + local + 2);
        }
        None
    }

    // Step one visual unit inside a cell without landing inside `\|` or `<br>`.
    pub(super) fn step(b: &Buffer, range: &Range<usize>, at: usize, back: bool) -> usize {
        let at = at.clamp(range.start, range.end);
        if back {
            if at <= range.start {
                return range.start;
            }
            if let Some(tok) = Self::token_at(b, range, at, true) {
                return tok.start;
            }
            Buffer::previous_in(&b.text[range.clone()], at - range.start) + range.start
        } else {
            if at >= range.end {
                return range.end;
            }
            if let Some(tok) = Self::token_at(b, range, at, false) {
                return tok.end;
            }
            let raw = &b.text[range.clone()];
            let local = at - range.start;
            let next = raw[local..].graphemes(true).next().map_or(0, str::len);
            (at + next).min(range.end)
        }
    }

    fn word_target(b: &Buffer, range: &Range<usize>, back: bool, clamp_line: bool) -> usize {
        let raw = &b.text[range.clone()];
        let spans = markdown::edit_spans(raw);
        let display = DisplayText::cell(raw, &spans, None);
        let disp = display.display(b.head.saturating_sub(range.start).min(raw.len()));
        let target = if back {
            let mut at = display.text[..disp]
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            if clamp_line && let Some(nl) = display.text[..disp].rfind('\n') {
                at = at.max(nl + 1);
            }
            at
        } else {
            let mut at = display.text[disp..]
                .unicode_word_indices()
                .next()
                .map_or(display.text.len(), |(i, w)| disp + i + w.len());
            if clamp_line && let Some(nl) = display.text[disp..].find('\n') {
                at = at.min(disp + nl);
            }
            at
        };
        if target == disp {
            return b.head;
        }
        let local = if back {
            display.source(target)
        } else {
            display.source_before_marker(target)
        };
        let mapped = range.start + local.min(raw.len());
        if back {
            mapped.min(b.head)
        } else {
            mapped.max(b.head)
        }
    }

    // Keep word selections and deletions in a formatted cell from eating one
    // side of a delimiter pair or a link URL while leaving its partner orphaned.
    pub(super) fn balance_word_edit(raw: &str, mut edit: Range<usize>) -> Range<usize> {
        if edit.is_empty() {
            return edit;
        }
        let mut spans = markdown::edit_spans(raw);
        spans.sort_unstable_by_key(|s| s.outer.len());
        loop {
            let prev = edit.clone();
            for span in &spans {
                let touches_open = span.outer.start < span.inner.start
                    && edit.start < span.inner.start
                    && edit.end > span.outer.start;
                let touches_close = span.inner.end < span.outer.end
                    && edit.start < span.outer.end
                    && edit.end > span.inner.end;
                if touches_open && touches_close {
                    edit.start = edit.start.min(span.outer.start);
                    edit.end = edit.end.max(span.outer.end);
                } else if touches_open {
                    if edit.end >= span.inner.end
                        || edit.start < span.outer.start && edit.end > span.inner.start
                    {
                        edit.start = edit.start.min(span.outer.start);
                        edit.end = span.outer.end;
                    } else if edit.end <= span.inner.start {
                        edit.end = span.outer.start;
                        edit.start = edit.start.min(edit.end);
                    } else {
                        edit.start = edit.start.max(span.inner.start);
                    }
                } else if touches_close {
                    if edit.start <= span.inner.start
                        || edit.end > span.outer.end && edit.start < span.inner.end
                    {
                        edit.start = span.outer.start;
                        edit.end = edit.end.max(span.outer.end);
                    } else if edit.start >= span.inner.end {
                        edit.start = span.outer.end;
                        edit.end = edit.end.max(edit.start);
                    } else {
                        edit.end = edit.end.min(span.inner.end);
                    }
                }
            }
            if edit == prev {
                break;
            }
        }
        edit
    }

    fn append(self, b: &mut Buffer) {
        let end = b.line(self.first + self.last + 1).end;
        b.edit(
            end..end,
            &format!("{}|{}", b.line_ending(), "  |".repeat(self.cols)),
        );
    }

    fn prepend(self, b: &mut Buffer) {
        let head = b.line(self.first);
        let sep = b.line(self.first + 1);
        let nl = b.line_ending();
        let text = format!(
            "|{}{nl}{}{nl}{}",
            "  |".repeat(self.cols),
            &b.text[sep.clone()],
            &b.text[head.clone()]
        );
        b.edit(head.start..sep.end, &text);
    }

    // An exposed separator becomes an outer pipe when the edge cell empties.
    // Replace the line once so undo and live row activation see one change.
    pub fn delete(self, b: &mut Buffer, cell: Range<usize>, range: Range<usize>) {
        if range == cell && !cell.is_empty() {
            let line = b.line(self.line());
            let left = &b.text[line.start..cell.start];
            let right = &b.text[cell.end..line.end];
            let first = left.trim_start_matches('\u{feff}').trim().is_empty();
            let last = right.trim().is_empty();
            if first || last {
                let prefix = if first { "| " } else { "" };
                let suffix = if last { " |" } else { "" };
                let row = format!("{left}{prefix}{suffix}{right}");
                b.edit(line, &row);
                if let Some(empty) = self.ranges(b).get(self.col) {
                    b.goto(empty.start, false);
                }
                return;
            }
        }
        b.edit(range, "");
    }

    pub fn key(
        mut self,
        b: &mut Buffer,
        range: Range<usize>,
        key: &str,
        shift: bool,
        cmd: bool,
    ) -> bool {
        let selection = b.selection();
        let mut go = |at| b.goto(at, shift);
        match (cmd, key) {
            (true, "a") => {
                b.goto(range.start, false);
                b.goto(range.end, true);
            }
            (true, "left" | "right") => {
                let back = key == "left";
                let at = Self::word_target(b, &range, back, false);
                if shift {
                    let raw = &b.text[range.clone()];
                    let local_anchor = b.anchor.saturating_sub(range.start);
                    let local_head = b.head.saturating_sub(range.start);
                    let mut local_target = at.saturating_sub(range.start);
                    let shrinking =
                        (back && local_head > local_anchor) || (!back && local_head < local_anchor);
                    let balance = |t: usize| {
                        Self::balance_word_edit(raw, local_anchor.min(t)..local_anchor.max(t))
                    };
                    let mut balanced = balance(local_target);
                    if shrinking && local_target != local_head {
                        let moved = if back { balanced.end } else { balanced.start };
                        if moved == local_head {
                            let spans = markdown::edit_spans(raw);
                            if back {
                                if let Some(edge) = spans
                                    .iter()
                                    .filter(|s| {
                                        s.outer.start < local_target && local_target <= s.outer.end
                                    })
                                    .map(|s| s.outer.start)
                                    .min()
                                {
                                    local_target = edge.max(local_anchor);
                                    balanced = balance(local_target);
                                }
                            } else if let Some(edge) = spans
                                .iter()
                                .filter(|s| {
                                    s.outer.start <= local_target && local_target < s.outer.end
                                })
                                .map(|s| s.outer.end)
                                .max()
                            {
                                local_target = edge.min(local_anchor);
                                balanced = balance(local_target);
                            }
                        }
                    }
                    if local_target <= local_anchor {
                        b.goto(range.start + balanced.end, false);
                        b.goto(range.start + balanced.start, true);
                    } else {
                        b.goto(range.start + balanced.start, false);
                        b.goto(range.start + balanced.end, true);
                    }
                } else {
                    b.goto(at, false);
                }
            }
            (true, "backspace" | "delete") if selection.is_empty() => {
                let back = key == "backspace";
                let edit_range = if let Some(tok) = Self::token(b, &range, back) {
                    tok
                } else {
                    let raw_edit = if back {
                        Self::word_target(b, &range, true, true)..b.head
                    } else {
                        b.head..Self::word_target(b, &range, false, true)
                    };
                    let local = raw_edit.start.saturating_sub(range.start)
                        ..raw_edit.end.saturating_sub(range.start);
                    let balanced = Self::balance_word_edit(&b.text[range.clone()], local);
                    range.start + balanced.start..range.start + balanced.end
                };
                if !edit_range.is_empty() {
                    self.delete(b, range, edit_range);
                }
            }
            (false, "home") => go(range.start),
            (false, "end") => go(range.end),
            (false, "enter") if shift => b.edit(selection, "<br>"),
            (false, "backspace" | "delete") if selection.is_empty() => {
                let back = key == "backspace";
                if (back && b.head == range.start) || (!back && b.head == range.end) {
                    return true;
                }
                if let Some(token) = Self::token(b, &range, back) {
                    self.delete(b, range, token);
                } else {
                    return false;
                }
            }
            (false, "tab" | "enter" | "left" | "right" | "up" | "down") => {
                let select = matches!(key, "tab" | "enter");
                let back = key == "left" || key == "up" || key == "tab" && shift;
                let vertical = matches!(key, "enter" | "up" | "down");
                if !vertical && !select {
                    if !selection.is_empty() && !shift {
                        return false;
                    }
                    if let Some(token) = Self::token(b, &range, back) {
                        b.goto(if back { token.start } else { token.end }, shift);
                        return true;
                    }
                    if (back && b.head > range.start) || (!back && b.head < range.end) {
                        return false;
                    }
                }
                if !select && shift {
                    return true;
                }
                let offset = b.text[range.start..b.head].chars().count();
                if !vertical && back && self.col > 0 {
                    self.col -= 1
                } else if !vertical && !back && self.col + 1 < self.cols {
                    self.col += 1
                } else {
                    if !vertical {
                        self.col = if back { self.cols - 1 } else { 0 };
                    }
                    if back {
                        if self.row > 0 {
                            self.row -= 1
                        } else if select {
                            self.prepend(b)
                        } else {
                            if self.first > 0 {
                                b.goto(b.line(self.first - 1).end, false)
                            }
                            return true;
                        }
                    } else {
                        if self.row == self.last {
                            if select {
                                self.append(b)
                            } else {
                                if let Some(&at) = b.lines.get(self.first + self.last + 2) {
                                    b.goto(at, false)
                                } else {
                                    let end = b.text.len();
                                    b.goto(end, false);
                                    b.virtual_line =
                                        Some(super::buffer::VirtualLine::AfterFence(end));
                                }
                                return true;
                            }
                        }
                        self.row += 1;
                    }
                }
                if let Some(dest) = self.ensure_col(b, self.col) {
                    if select {
                        b.goto(dest.start, false);
                        b.goto(dest.end, true)
                    } else if vertical {
                        let at = b.text[dest.clone()]
                            .char_indices()
                            .nth(offset)
                            .map_or(dest.end, |(i, _)| dest.start + i);
                        b.goto(at, false)
                    } else {
                        b.goto(if back { dest.end } else { dest.start }, false)
                    }
                }
            }
            _ => return false,
        }
        true
    }
}

pub(super) fn cell_input(
    b: &Buffer,
    cell_start: usize,
    range: &Range<usize>,
    text: &str,
) -> (String, bool) {
    let start = range.start;
    let before_bs = b.text[cell_start.min(start)..start]
        .bytes()
        .rev()
        .take_while(|&c| c == b'\\')
        .count();
    let encoded = if text.contains(['|', '\r', '\n']) {
        encode_at(text, before_bs % 2 == 1)
    } else {
        text.to_owned()
    };
    let trailing_bs = if encoded.bytes().all(|c| c == b'\\') {
        before_bs + encoded.len()
    } else {
        encoded.bytes().rev().take_while(|&c| c == b'\\').count()
    };
    let pad_pipe = trailing_bs % 2 == 1 && b.text[range.end..].starts_with('|');
    (encoded, pad_pipe)
}

pub(super) fn encode(text: &str) -> String {
    encode_at(text, false)
}

pub(super) fn encode_at(text: &str, odd_backslashes_before: bool) -> String {
    let mut value = String::new();
    let mut escaped = false;
    for (i, c) in text.replace("\r\n", "\n").chars().enumerate() {
        match c {
            '\n' | '\r' => value.push_str("<br>"),
            '|' if i == 0 && odd_backslashes_before => {
                // Preceding buffer ends in an unpaired `\`: pair it so it stays
                // literal and escape `|` so the pipe stays inside the cell.
                value.push_str(r"\\|");
            }
            '|' if !escaped => value.push_str(r"\|"),
            _ => value.push(c),
        }
        escaped = c == '\\' && !escaped;
    }
    value
}

// GFM requires the same width as the separator. Keep excess source text
// in the final heading, escaping the separators that now belong to it.
fn fit_header(cells: &mut Vec<String>, cols: usize) {
    if cells.len() > cols {
        let tail = cells.split_off(cols - 1);
        cells.push(tail.join(r" \| "));
    }
    cells.resize(cols, String::new());
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Above,
    Below,
    Left,
    Right,
    DeleteRow,
    DeleteColumn,
    Align(&'static str),
}

impl Cell {
    pub fn actions(self) -> Vec<(&'static str, &'static str, Action)> {
        use Action::*;
        let mut items = vec![
            ("row-above", "Insert row above", Above),
            ("row-below", "Insert row below", Below),
            ("column-left", "Insert column left", Left),
            ("column-right", "Insert column right", Right),
            ("align-left", "Align left", Align(":---")),
            ("align-center", "Align center", Align(":---:")),
            ("align-right", "Align right", Align("---:")),
        ];
        if self.last > 0 {
            items.push(("delete-row", "Delete row", DeleteRow));
        }
        if self.cols > 1 {
            items.push(("delete-column", "Delete column", DeleteColumn));
        }
        items
    }

    // Keep row/column edits in one undo record. Treat the separator as a
    // separate row so promoting or demoting a header preserves alignment.
    fn change(mut self, b: &mut Buffer, action: Action) {
        use Action::*;
        let start = b.lines[self.first];
        let end = b.line(self.first + self.last + 1).end;
        let mut lines: Vec<_> = (self.first..=self.first + self.last + 1)
            .map(|i| b.text[b.line(i)].to_owned())
            .collect();
        let sep = lines.remove(1);
        match action {
            Above | Below => {
                self.row += usize::from(matches!(action, Below));
                lines.insert(self.row, format!("|{}", "  |".repeat(self.cols)));
            }
            DeleteRow => {
                lines.remove(self.row);
                if self.row == 0 {
                    let mut cells = grid::values(&lines[0]);
                    if cells.len() != self.cols {
                        fit_header(&mut cells, self.cols);
                        lines[0] = format!("| {} |", cells.join(" | "));
                    }
                }
                self.row = self.row.min(lines.len() - 1);
            }
            _ => {}
        }
        lines.insert(1, sep);
        if matches!(action, Left | Right | DeleteColumn | Align(_)) {
            self.col += usize::from(matches!(action, Right));
            for (i, line) in lines.iter_mut().enumerate() {
                if matches!(action, Align(_)) && i != 1 {
                    continue;
                }
                let mut cells: Vec<_> = markdown::table_cells(line)
                    .into_iter()
                    .map(|r| &line[r])
                    .collect();
                cells.resize(cells.len().max(self.cols), "");
                match action {
                    Left | Right => cells.insert(self.col, if i == 1 { "---" } else { "" }),
                    DeleteColumn => {
                        cells.remove(self.col);
                    }
                    Align(marker) => cells[self.col] = marker,
                    _ => unreachable!(),
                }
                *line = format!("| {} |", cells.join(" | "));
            }
            if matches!(action, DeleteColumn) {
                self.col = self.col.min(self.cols - 2);
            } else if matches!(action, Left | Right) {
                self.cols += 1;
            }
        }
        b.edit(start..end, &lines.join(b.line_ending()));
        if let Some(dest) = self.ranges(b).get(self.col) {
            b.goto(dest.start, false);
        }
    }
}

impl Viewer {
    pub(crate) fn extend_table(&mut self, ix: usize, column: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_mut()
            && tab.ensure_editor()
        {
            if tab.sync_stale() {
                cx.notify();
                return;
            }
            if let Some(mut cell) = tab.table(ix) {
                cell.col = if column { cell.cols - 1 } else { 0 };
                let ed = tab.editor.as_mut().unwrap();
                ed.vim.cancel_transient(&ed.buffer);
                let b = &mut ed.buffer;
                if column {
                    cell.change(b, Action::Right);
                } else {
                    cell.append(b);
                    cell.row += 1;
                    b.goto(cell.ranges(b)[0].start, false);
                }
                ed.vim.reset_insert(&ed.buffer);
                let at = ed.buffer.head;
                tab.activate(at, true);
                cx.notify();
            }
        }
    }

    pub(super) fn table_action(&mut self, action: Action, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(tab) = self.tabs.active_mut()
            && let Some(cell) = tab.live().and_then(|l| l.cell)
        {
            let b = &mut tab.editor.as_mut().unwrap().buffer;
            cell.change(b, action);
            let at = b.head;
            tab.activate(at, true);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};

    #[test]
    fn table_commands_preserve_alignment_and_surrounding_prose() {
        let source = "Before\n\n| A | B |\n| :--- | ---: |\n| x | y |\n\nAfter";
        let cell = Cell {
            first: 2,
            last: 1,
            cols: 2,
            row: 1,
            col: 1,
        };
        for (action, grid) in [
            (Above, "| A | B |\n| :--- | ---: |\n|  |  |\n| x | y |"),
            (Below, "| A | B |\n| :--- | ---: |\n| x | y |\n|  |  |"),
            (DeleteRow, "| A | B |\n| :--- | ---: |"),
            (DeleteColumn, "| A |\n| :--- |\n| x |"),
            (Align(":---:"), "| A | B |\n| :--- | :---: |\n| x | y |"),
            (Right, "| A | B |  |\n| :--- | ---: | --- |\n| x | y |  |"),
            (Left, "| A |  | B |\n| :--- | --- | ---: |\n| x |  | y |"),
        ] {
            let mut b = Buffer::new(source.into());
            cell.change(&mut b, action);
            assert_eq!(b.text, format!("Before\n\n{grid}\n\nAfter"));
            b.history(false);
            assert_eq!(b.text, source);
        }
        assert_eq!(cell.actions().len(), 9);
        assert_eq!(
            Cell {
                last: 0,
                cols: 1,
                ..cell
            }
            .actions()
            .len(),
            7
        );
    }

    #[test]
    fn table_paste_keeps_breaks_and_literal_pipes_in_one_cell() {
        assert_eq!(
            encode("one|two\r\n三\\|4\rfive\n"),
            "one\\|two<br>三\\|4<br>five<br>"
        );
    }

    #[test]
    fn ensure_col_handles_trailing_escaped_and_unescaped_pipes() {
        let cell = Cell {
            first: 0,
            last: 1,
            cols: 2,
            row: 1,
            col: 0,
        };
        let mut b = Buffer::new("| A | B |\n| --- | --- |\n| a \\|".into());
        let range = cell.ensure_col(&mut b, 1).expect("column 1 created");
        assert_eq!(b.text, "| A | B |\n| --- | --- |\n| a \\| |  |");
        assert_eq!(cell.ranges(&b).len(), 2);
        assert!(range.start <= range.end);

        let mut b2 = Buffer::new("| A | B |\n| --- | --- |\n| a \\\\|".into());
        cell.ensure_col(&mut b2, 1).expect("column 1 created");
        assert_eq!(b2.text, "| A | B |\n| --- | --- |\n| a \\\\|  |");
        assert_eq!(cell.ranges(&b2).len(), 2);
    }
}
