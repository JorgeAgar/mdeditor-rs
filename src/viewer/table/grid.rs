//! Rectangles use visible row numbers. The separator belongs to the columns,
//! never to a row selection. Keep the gesture on the live cell so switching
//! views, reloading or leaving the table drops it together with the caret.
use super::*;
use std::ops::RangeInclusive;

#[derive(Clone, Copy)]
pub(in crate::viewer) struct Grid {
    anchor: Cell,
    head: Cell,
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
struct Drag {
    column: bool,
    // Insertion boundary in the original grid, before removing the source.
    boundary: usize,
}

impl Grid {
    fn new(anchor: Cell, head: Cell) -> Self {
        Self {
            anchor,
            head,
            drag: None,
        }
    }

    fn rows(self) -> RangeInclusive<usize> {
        self.anchor.row.min(self.head.row)..=self.anchor.row.max(self.head.row)
    }

    fn cols(self) -> RangeInclusive<usize> {
        self.anchor.col.min(self.head.col)..=self.anchor.col.max(self.head.col)
    }

    pub(in crate::viewer) fn contains(self, cell: Cell) -> bool {
        self.anchor.first == cell.first
            && self.rows().contains(&cell.row)
            && self.cols().contains(&cell.col)
    }

    fn corner(self) -> Cell {
        Cell {
            row: *self.rows().start(),
            col: *self.cols().start(),
            ..self.anchor
        }
    }

    fn whole(mut cell: Cell, column: bool) -> Self {
        if column {
            cell.row = 0
        } else {
            cell.col = 0
        }
        let mut head = cell;
        if column {
            head.row = cell.last
        } else {
            head.col = cell.cols - 1
        }
        Self::new(cell, head)
    }

    pub(in crate::viewer) fn copied(self, b: &Buffer) -> String {
        let mut widths = vec![3; self.cols().count()];
        let mut data = Vec::new();
        for row in self.rows() {
            let cells = Cell { row, ..self.anchor }.ranges(b);
            let mut line = Vec::new();
            for (i, col) in self.cols().enumerate() {
                let text = cells.get(col).map_or("", |r| &b.text[r.clone()]);
                widths[i] = widths[i].max(text.chars().count());
                line.push(text);
            }
            data.push(line);
        }
        let mut lines = Vec::new();
        for (row, line) in data.iter().enumerate() {
            let fields = line
                .iter()
                .zip(&widths)
                .map(|(s, w)| format!("{s:w$}"))
                .collect::<Vec<_>>();
            lines.push(format!("| {} |", fields.join(" | ")));
            if row == 0 {
                let sep = widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>();
                lines.push(format!("| {} |", sep.join(" | ")));
            }
        }
        lines.join("\n")
    }
}

type Matrix = Vec<Vec<String>>;

pub(super) fn values(line: &str) -> Vec<String> {
    markdown::table_cells(line)
        .into_iter()
        .map(|r| line[r].to_owned())
        .collect()
}

// Accept a copied Markdown rectangle or spreadsheet TSV. A plain multiline
// string still follows the single-cell paste path.
fn clipboard_grid(text: &str) -> Option<Matrix> {
    let text = text.trim_end_matches(['\r', '\n']);
    if text.contains('|') && text.contains('\n') {
        let doc = markdown::parse(text);
        if let [Block::Table { header, rows, .. }] = doc.blocks.as_slice()
            && text.lines().count() == rows.len() + 2
        {
            return Some(
                text.lines()
                    .enumerate()
                    .filter(|(i, _)| *i != 1)
                    .map(|(_, s)| {
                        let mut row = values(s);
                        row.resize(header.len(), String::new());
                        row
                    })
                    .collect(),
            );
        }
    }
    if !text.contains('\t') {
        return None;
    }
    let literal = || {
        Some(
            text.lines()
                .map(|line| line.split('\t').map(encode).collect())
                .collect(),
        )
    };
    if !text.contains('"') {
        return literal();
    }
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' if quoted => {
                if !matches!(chars.peek(), None | Some('\t' | '\r' | '\n')) {
                    return literal();
                }
                quoted = false;
            }
            '"' if field.is_empty() => quoted = true,
            '\t' | '\n' | '\r' if !quoted => {
                row.push(encode(&field));
                field.clear();
                if c != '\t' {
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    rows.push(std::mem::take(&mut row));
                }
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return literal();
    }
    row.push(encode(&field));
    rows.push(row);
    Some(rows)
}

impl Cell {
    fn destination(self, b: &Buffer) -> usize {
        self.ranges(b)
            .get(self.col)
            .map_or(b.line(self.line()).end, |r| r.start)
    }

    // Structural edits operate on raw cell text, including Markdown escapes.
    // Preserve the original spelling of untouched lines and commit once.
    fn rewrite(self, b: &mut Buffer, edit: impl FnOnce(&mut Matrix, &mut Vec<String>)) {
        let range = b.lines[self.first]..b.line(self.first + self.last + 1).end;
        let lines: Vec<_> = (self.first..=self.first + self.last + 1)
            .map(|i| &b.text[b.line(i)])
            .collect();
        let mut data: Matrix = lines
            .iter()
            .map(|s| {
                let mut cells = values(s);
                cells.resize(cells.len().max(self.cols), String::new());
                cells
            })
            .collect();
        let mut sep = data.remove(1);
        edit(&mut data, &mut sep);
        fit_header(&mut data[0], sep.len());
        data.insert(1, sep);
        let out = data
            .iter()
            .enumerate()
            .map(|(i, row)| {
                if let Some(line) = lines.get(i)
                    && values(line) == *row
                {
                    (*line).to_owned()
                } else {
                    format!("| {} |", row.join(" | "))
                }
            })
            .collect::<Vec<_>>()
            .join(b.line_ending());
        b.edit(range, &out);
    }
}

impl Tab {
    pub(in crate::viewer) fn grid_paint(&self) -> Option<render::GridPaint> {
        let live = self.live()?;
        let grid = live.grid?;
        let first = live.ix - live.cell?.row;
        let rows = grid.rows();
        let marker = grid.drag.and_then(|drag| {
            let source = if drag.column {
                grid.anchor.col
            } else {
                grid.anchor.row
            };
            (drag.boundary != source && drag.boundary != source + 1)
                .then_some((drag.column, drag.boundary))
        });
        Some(render::GridPaint {
            first,
            rows: first + rows.start()..=first + rows.end(),
            cols: grid.cols(),
            marker,
        })
    }

    fn set_grid(&mut self, grid: Option<Grid>) {
        let ed = self.editor.as_mut().unwrap();
        let live = ed.live.as_mut().unwrap();
        live.grid = grid;
        ed.buffer.goto(ed.buffer.head, false);
        self.selection = None;
    }

    fn focus_grid(&mut self, grid: Grid) {
        let at = grid
            .anchor
            .destination(&self.editor.as_ref().unwrap().buffer);
        self.activate(at, false);
        // A stale buffer can reparse into a different table on activation.
        if self.live().and_then(|l| l.cell).is_some_and(|c| {
            (c.first, c.last, c.cols) == (grid.anchor.first, grid.anchor.last, grid.anchor.cols)
        }) {
            self.set_grid(Some(grid));
        }
    }

    fn paste_grid(&mut self, start: Cell, data: Matrix) {
        let height = data.len();
        let width = data.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            return;
        }
        let last = start.last.max(start.row + height - 1);
        let cols = start.cols.max(start.col + width);
        let b = &mut self.editor.as_mut().unwrap().buffer;
        start.rewrite(b, |rows, sep| {
            sep.resize(cols, "---".into());
            rows.resize_with(last + 1, Vec::new);
            for row in rows.iter_mut() {
                row.resize(row.len().max(cols), String::new())
            }
            for (i, line) in data.into_iter().enumerate() {
                for (j, value) in line.into_iter().enumerate() {
                    rows[start.row + i][start.col + j] = value;
                }
            }
        });
        let anchor = Cell {
            last,
            cols,
            ..start
        };
        self.focus_grid(Grid::new(
            anchor,
            Cell {
                row: start.row + height - 1,
                col: start.col + width - 1,
                ..anchor
            },
        ));
    }

    fn edit_grid(&mut self, grid: Grid, marker: &str) {
        let b = &mut self.editor.as_mut().unwrap().buffer;
        grid.anchor.rewrite(b, |rows, _| {
            for row in &mut rows[grid.rows()] {
                for field in &mut row[grid.cols()] {
                    if marker.is_empty() {
                        field.clear()
                    } else if !field.is_empty() {
                        *field = toggle_cell_marker(field, marker);
                    }
                }
            }
        });
        self.focus_grid(grid);
    }

    pub(in crate::viewer) fn grid_key(
        &mut self,
        key: &str,
        shift: bool,
        cmd: bool,
        cx: &mut Context<Viewer>,
    ) -> bool {
        let Some(live) = self.live() else {
            return false;
        };
        let Some(cell) = live.cell else { return false };
        let b = &self.editor.as_ref().unwrap().buffer;
        let grid = live.grid;
        if cmd && key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                return true;
            };
            if let Some(data) = clipboard_grid(&text) {
                self.paste_grid(grid.map_or(cell, Grid::corner), data);
            } else if let Some(grid) = grid {
                self.paste_grid(grid.corner(), vec![vec![encode(&text)]]);
            } else {
                let range = b.selection();
                let (mut value, pad) = cell_input(b, live.range.start, &range, &text);
                let head = range.start + value.len();
                if pad {
                    value.push(' ');
                }
                let b = &mut self.editor.as_mut().unwrap().buffer;
                b.edit(range, &value);
                b.goto(head, false);
                self.update_live();
            }
            return true;
        }
        if !cmd && shift && matches!(key, "left" | "right" | "up" | "down") {
            if grid.is_none()
                && ((key == "left" && b.head > live.range.start)
                    || (key == "right" && b.head < live.range.end)
                    || (matches!(key, "up" | "down")
                        && live.vertical(b, if key == "up" { -1 } else { 1 }).is_some()))
            {
                return false;
            }
            let mut selection = grid.unwrap_or(Grid::new(cell, cell));
            let end = &mut selection.head;
            match key {
                "left" => end.col = end.col.saturating_sub(1),
                "right" => end.col = (end.col + 1).min(cell.cols - 1),
                "up" => end.row = end.row.saturating_sub(1),
                _ => end.row = (end.row + 1).min(cell.last),
            }
            if grid.is_none() && selection.head == cell {
                return false;
            }
            let ix = live.ix - cell.row + selection.head.row;
            self.focus_grid(selection);
            if self.list.bounds_for_item(ix).is_some() {
                self.list.scroll_to_reveal_item(ix);
            }
            return true;
        }
        let Some(grid) = grid else { return false };
        match (cmd, key) {
            (true, "c" | "x") => {
                cx.write_to_clipboard(ClipboardItem::new_string(grid.copied(b)));
                if key == "x" {
                    self.edit_grid(grid, "");
                }
            }
            (true, "a") => self.set_grid(Some(Grid::new(
                Cell {
                    row: 0,
                    col: 0,
                    ..cell
                },
                Cell {
                    row: cell.last,
                    col: cell.cols - 1,
                    ..cell
                },
            ))),
            (true, "b" | "i") => self.edit_grid(grid, if key == "b" { "**" } else { "*" }),
            (_, "backspace" | "delete") => self.edit_grid(grid, ""),
            (false, "escape") => self.set_grid(None),
            (true, "z" | "y" | "k")
            | (
                _,
                "left" | "right" | "up" | "down" | "tab" | "enter" | "home" | "end" | "pageup"
                | "pagedown",
            ) => {
                self.set_grid(None);
                return false;
            }
            _ => return false,
        }
        true
    }
}

impl Tab {
    pub(in crate::viewer) fn extend_grid(&mut self, to: Cell) -> bool {
        let Some(live) = self.live() else {
            return false;
        };
        let Some(cell) = live.cell.filter(|c| c.first == to.first) else {
            return false;
        };
        if live.grid.is_none() && to == cell {
            return false;
        }
        let anchor = live.grid.map_or(cell, |s| s.anchor);
        self.focus_grid(Grid::new(anchor, to));
        true
    }

    pub(in crate::viewer) fn drag_grid(&mut self, p: Point<Pixels>, vim: bool, zoom: f32) -> bool {
        let Some(live) = self.live() else {
            return false;
        };
        let Some(cell) = live.cell else { return false };
        if live.grid.is_none()
            && let Some(b) = self.editor.as_ref().map(|e| &e.buffer)
            && b.anchor != b.head
        {
            let table_start = b.lines[cell.first];
            let table_end = b.line(cell.first + cell.last + 1).end;
            if !(table_start..=table_end).contains(&b.anchor) {
                return false;
            }
        }
        let first = live.ix - cell.row;
        let ix = self.row_at(p.y).clamp(first, first + cell.last);
        let Some(bounds) = self.list.bounds_for_item(ix) else {
            return true;
        };
        let max_width = render::table_width(&self.doc.blocks[self.rows[first].block()], zoom);
        let gutter = if vim && self.editor.is_some() {
            super::super::vim::PREVIEW_GUTTER
        } else {
            0.
        };
        let (left, width) = super::horizontal(bounds, max_width, gutter);
        let x = (f32::from(p.x) - left) / width * cell.cols as f32;
        let col = (x as usize).min(cell.cols - 1);
        let row = ix - first;
        if let Some(mut grid) = live.grid
            && let Some(drag) = &mut grid.drag
        {
            drag.boundary = if drag.column {
                (x.round() as usize).min(cell.cols)
            } else {
                // The first list item has 32 px above it, the last table
                // row has 16 px below it. Only the cell counts for dropping.
                let top = if ix == 0 { px(32.) } else { px(0.) };
                let bottom = if row == cell.last { px(16.) } else { px(0.) };
                row + usize::from(p.y >= bounds.center().y + (top - bottom) / 2.)
            };
            self.set_grid(Some(grid));
            return true;
        }
        if live.grid.is_none() && cell.row == row && cell.col == col {
            return false;
        }
        let head = Cell { row, col, ..cell };
        if let Some(grid) = live.grid {
            self.set_grid(Some(Grid { head, ..grid }));
        } else {
            self.focus_grid(Grid::new(cell, head));
        }
        true
    }

    pub(in crate::viewer) fn cancel_grid_drag(&mut self) {
        if let Some(grid) = self
            .editor
            .as_mut()
            .and_then(|ed| ed.live.as_mut())
            .and_then(|live| live.grid.as_mut())
        {
            grid.drag = None;
        }
    }

    fn drop_grid(&mut self) {
        let Some(mut grid) = self.live().and_then(|l| l.grid) else {
            return;
        };
        let Some(drag) = grid.drag.take() else { return };
        let mut cell = grid.anchor;
        let from = if drag.column { cell.col } else { cell.row };
        let to = drag.boundary - usize::from(drag.boundary > from);
        if from == to {
            self.set_grid(Some(grid));
            return;
        }
        let b = &mut self.editor.as_mut().unwrap().buffer;
        cell.rewrite(b, |rows, sep| {
            if drag.column {
                for row in rows.iter_mut().chain(std::iter::once(sep)) {
                    let value = row.remove(from);
                    row.insert(to, value);
                }
            } else {
                let row = rows.remove(from);
                rows.insert(to, row);
            }
        });
        if drag.column {
            cell.col = to
        } else {
            cell.row = to
        }
        self.focus_grid(Grid::whole(cell, drag.column));
    }
}

impl Viewer {
    pub(crate) fn grid_handle(&mut self, ix: usize, col: Option<usize>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if !tab.ensure_editor() {
            return;
        }
        if tab.sync_stale() {
            cx.notify();
            return;
        }
        let Some(mut cell) = tab.table(ix) else {
            return;
        };
        if let Some(ed) = tab.editor.as_mut() {
            ed.vim.escape(&mut ed.buffer, ed.live.as_ref());
        }
        tab.motion.stop();
        let tab_id = tab.id;
        cell.col = col.unwrap_or(0);
        let mut grid = Grid::whole(cell, col.is_some());
        grid.drag = Some(Drag {
            column: col.is_some(),
            boundary: col.unwrap_or(cell.row),
        });
        tab.focus_grid(grid);
        self.selecting = None;
        self.editor_drag = Some(tab_id);
        self.menu = None;
        cx.notify();
    }

    pub(in crate::viewer) fn grid_release(
        &mut self,
        e: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_drag = None;
        let vim = self.vim_enabled();
        let zoom = self.zoom_factor();
        let mut ended = false;
        if let Some(tab) = self.tabs.active_mut()
            && tab
                .live()
                .and_then(|l| l.grid)
                .is_some_and(|g| g.drag.is_some())
        {
            if tab.list.viewport_bounds().contains(&e.position) {
                tab.drag_grid(e.position, vim, zoom);
                tab.drop_grid();
            } else {
                tab.cancel_grid_drag();
            }
            ended = true;
            cx.notify();
        }
        let dragged = self.live_drag_tab.take();
        if ended
            || self.tabs.active().is_some_and(|tab| {
                (tab.editing() || tab.live().is_some())
                    && (dragged == Some(tab.id) || tab.viewport_bounds().contains(&e.position))
            })
        {
            self.share_primary(cx);
        }
    }
}

pub(in crate::viewer) fn toggle_cell_marker(field: &str, marker: &str) -> String {
    let want = match marker {
        "**" => markdown::BOLD,
        "*" => markdown::ITALIC,
        _ => unreachable!("toggle_cell_marker only handles bold and italic"),
    };
    if let Some(span) = markdown::edit_spans(field).into_iter().find(|s| {
        s.style == want
            && s.inner.start - s.outer.start == marker.len()
            && s.outer.end - s.inner.end == marker.len()
            && field[..s.outer.start].bytes().all(|b| b == b'*')
            && field[s.outer.end..].bytes().all(|b| b == b'*')
            && s.outer.start == field.len() - s.outer.end
            && field[s.outer.start..s.inner.start] == *marker
            && field[s.inner.end..s.outer.end] == *marker
    }) {
        let mut out = String::with_capacity(field.len() - marker.len() * 2);
        out.push_str(&field[..span.outer.start]);
        out.push_str(&field[span.inner.clone()]);
        out.push_str(&field[span.outer.end..]);
        out
    } else {
        format!("{marker}{field}{marker}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_marker_toggle_preserves_combined_bold_and_italic() {
        assert_eq!(toggle_cell_marker("Total", "**"), "**Total**");
        assert_eq!(toggle_cell_marker("**Total**", "*"), "***Total***");
        assert_eq!(toggle_cell_marker("***Total***", "*"), "**Total**");
        assert_eq!(toggle_cell_marker("***Total***", "**"), "*Total*");
        assert_eq!(toggle_cell_marker("**Total**", "**"), "Total");
        assert_eq!(toggle_cell_marker("*Total*", "*"), "Total");
        assert_eq!(toggle_cell_marker("*Total*", "**"), "***Total***");
        assert_eq!(
            toggle_cell_marker("**a** and **b**", "**"),
            "****a** and **b****"
        );
    }

    #[test]
    fn quoted_spreadsheet_cells() {
        assert_eq!(
            clipboard_grid("\"Line 1\r\nLine 2\"\t\"Done \"\"ok\"\"\"\r\n").unwrap(),
            [["Line 1<br>Line 2", "Done \"ok\""]]
        );
    }

    #[test]
    fn literal_quotes_in_unquoted_tsv() {
        assert_eq!(
            clipboard_grid("\"5 degrees\t20").unwrap(),
            [["\"5 degrees", "20"]]
        );
        assert_eq!(
            clipboard_grid("\"5\" degrees\t20").unwrap(),
            [["\"5\" degrees", "20"]]
        );
    }

    #[test]
    fn uneven_header_promotion() {
        let cell = Cell {
            first: 0,
            last: 1,
            cols: 2,
            row: 0,
            col: 0,
        };
        for (body, header) in [("| 1 |", "| 1 |  |"), ("| 1 | 2 | 3 |", r"| 1 | 2 \| 3 |")] {
            for drag in [true, false] {
                let src = format!("| A | B |\r\n| :--- | ---: |\r\n{body}");
                let mut b = Buffer::new(src.clone());
                if drag {
                    cell.rewrite(&mut b, |rows, _| rows.swap(0, 1));
                } else {
                    cell.change(&mut b, Action::DeleteRow);
                }
                assert_eq!(b.text.lines().next(), Some(header));
                assert_eq!(b.text.lines().nth(1), Some("| :--- | ---: |"));
                assert!(matches!(
                    markdown::parse_editor(&b.text).blocks.as_slice(),
                    [Block::Table { .. }]
                ));
                b.history(false);
                assert_eq!(b.text, src);
            }
        }
    }
}
