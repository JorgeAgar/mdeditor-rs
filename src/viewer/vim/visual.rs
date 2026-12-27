use super::*;

pub(super) fn insert_block(b: &mut Buffer, at: usize, text: &str) {
    insert_block_at_col(b, at, b.column_at(at), text);
}

fn insert_block_at_col(b: &mut Buffer, at: usize, col: usize, text: &str) {
    let row = b.row(at);
    let parts: Vec<_> = text.split('\n').collect();
    let end = b.line((row + parts.len() - 1).min(b.lines.len() - 1)).end;
    let mut result = String::new();
    let mut pos = at;
    for (i, part) in parts.iter().enumerate() {
        if row + i < b.lines.len() {
            let dest = b.offset_at(row + i, col);
            result.push_str(&b.text[pos..dest]);
            pos = dest;
            result.push_str(&" ".repeat(col.saturating_sub(b.column_at(dest))));
        } else {
            if pos < end {
                result.push_str(&b.text[pos..end]);
                pos = end;
            }
            result.push_str(b.line_ending());
            result.push_str(&" ".repeat(col));
        }
        result.push_str(part);
    }
    result.push_str(&b.text[pos..end]);
    b.edit(at..end, &result);
    b.goto(at, false);
}

#[derive(Clone, Copy)]
pub(super) struct Shape {
    kind: Kind,
    height: usize,
    width: usize,
}

impl State {
    pub(super) fn restore_shape(&mut self, b: &mut Buffer, shape: Shape) {
        self.visual = Some(Selection {
            anchor: b.head,
            kind: shape.kind,
        });
        let row = (b.row(b.head) + shape.height).min(b.lines.len() - 1);
        let col = if shape.kind == Kind::Char && shape.height > 0 {
            shape.width
        } else {
            b.column_at(b.head) + shape.width
        };
        b.goto(b.offset_at(row, col).min(last(b, row)), false);
    }

    pub(super) fn finish_block(&self, b: &mut Buffer, start: usize) {
        if self.typed.is_empty() || self.typed.contains('\n') || start > b.head {
            return;
        }
        let at = b.head;
        let row = b.row(start);
        let col = b.column_at(start);
        if row + 1 >= b.lines.len() {
            return;
        }
        let dest = b.offset_at(row + 1, col);
        insert_block_at_col(
            b,
            dest,
            col,
            &vec![self.typed.as_str(); self.block_rows].join("\n"),
        );
        b.goto(at, false);
    }

    pub(in crate::viewer) fn leave_visual(&mut self, b: &Buffer) {
        if let Some(sel) = self.visual.take() {
            self.saved = Some((sel, b.head));
        }
    }

    fn rows(&self, b: &Buffer) -> Range<usize> {
        let anchor = self.visual.map_or(b.head, |s| valid(b, s.anchor));
        b.row(anchor.min(b.head))..b.row(anchor.max(b.head)) + 1
    }

    pub(in crate::viewer) fn selection(&self, b: &Buffer, row: usize) -> Range<usize> {
        let Some(sel) = self.visual else {
            return b.selection();
        };
        let anchor = valid(b, sel.anchor);
        let rows = self.rows(b);
        match sel.kind {
            Kind::Char => anchor.min(b.head)..next(&b.text, anchor.max(b.head)),
            Kind::Line => {
                b.lines[rows.start]..b.lines.get(rows.end).copied().unwrap_or(b.text.len())
            }
            Kind::Block if rows.contains(&row) => {
                let (a, z) = (b.column_at(anchor), b.column_at(b.head));
                b.offset_at(row, a.min(z))..b.offset_at(row, a.max(z) + 1)
            }
            Kind::Block => 0..0,
        }
    }

    pub(super) fn apply_visual(
        &mut self,
        b: &mut Buffer,
        key: &str,
        reg: &mut Register,
        live: Option<&live::Live>,
    ) {
        let sel = self.visual.unwrap();
        let kind = sel.kind;
        let rows = self.rows(b);
        if key != "y" {
            let anchor = valid(b, sel.anchor);
            let width = if kind == Kind::Char && rows.len() > 1 {
                b.column_at(anchor.max(b.head))
            } else {
                b.column_at(anchor).abs_diff(b.column_at(b.head))
            };
            self.repeat_selection = Some(Shape {
                kind,
                height: rows.len() - 1,
                width,
            });
            self.repeat = key.into();
            self.typed.clear();
            self.after_caret = 0;
        }
        let ranges: Vec<_> = if kind == Kind::Block {
            rows.clone().map(|r| self.selection(b, r)).collect()
        } else {
            vec![self.selection(b, rows.start)]
        };
        self.leave_visual(b);
        let mut span = ranges[0].start..ranges.last().unwrap().end;
        if matches!(key, ">" | "<") {
            span = b.lines[rows.start]..b.line(rows.end - 1).end;
            let value = rows
                .clone()
                .map(|r| {
                    let text = &b.text[b.line(r)];
                    if key == ">" {
                        format!("    {text}")
                    } else if let Some(s) = text.strip_prefix('\t') {
                        s.to_string()
                    } else {
                        text[text.bytes().take(4).take_while(|&x| x == b' ').count()..].to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(b.line_ending());
            b.edit(span.clone(), &value);
            self.saved = Some((
                Selection {
                    kind: Kind::Line,
                    anchor: b.lines[rows.start],
                },
                b.lines[rows.end - 1],
            ));
        } else {
            if matches!(key, "d" | "x" | "c" | "y") {
                reg.kind = kind;
                reg.crlf = kind == Kind::Line && b.line_ending() == "\r\n";
                if kind == Kind::Line {
                    reg.text = b.text[b.lines[rows.start]..b.line(rows.end - 1).end].into();
                    if key == "c" {
                        span.end = b.line(rows.end - 1).end;
                    } else if rows.end == b.lines.len() && rows.start > 0 && key != "y" {
                        span.start = b.line(rows.start - 1).end;
                    }
                } else {
                    reg.text = ranges
                        .iter()
                        .map(|r| &b.text[r.clone()])
                        .collect::<Vec<_>>()
                        .join("\n");
                }
            }
            if key != "y" {
                let mut value = String::new();
                if kind != Kind::Line || matches!(key, "u" | "U") {
                    let mut pos = span.start;
                    for r in ranges {
                        value.push_str(&b.text[pos..r.start]);
                        let text = &b.text[r.clone()];
                        match key {
                            "u" => value.push_str(&text.to_lowercase()),
                            "U" => value.push_str(&text.to_uppercase()),
                            _ => {}
                        }
                        pos = r.end;
                    }
                }
                if value.is_empty()
                    && let Some(live) = live
                    && let Some(cell) = live.cell
                    && span == live.range
                {
                    cell.delete(b, live.range.clone(), span.clone());
                    span.start = b.head;
                } else {
                    b.edit(span.clone(), &value);
                }
            }
            if key == "c" {
                self.insert = Some(super::Insertion::new(b, span.start));
                if kind == Kind::Block {
                    self.block_rows = rows.len() - 1;
                }
            }
        }
        let dest = if key == "c" {
            span.start
        } else {
            span.start.min(last(b, b.row(span.start)))
        };
        b.goto(dest, false);
    }

    pub(super) fn ex(
        &mut self,
        b: &mut Buffer,
        cmd: &str,
        reg: &mut Register,
        live: Option<&live::Live>,
    ) -> bool {
        let visual = self.visual.is_some();
        let rows = self.rows(b);
        if visual && matches!(cmd, "d" | "y" | ">" | "<") {
            self.apply_visual(b, cmd, reg, live);
            return true;
        }
        self.leave_visual(b);
        if let Ok(n) = cmd.parse::<usize>() {
            let target = first(b, n.saturating_sub(1).min(b.lines.len() - 1));
            b.goto(target.min(last(b, b.row(target))), false);
            return true;
        }
        let mut target_rows = if cmd == "sort" && !visual {
            0..b.lines.len()
        } else {
            rows
        };
        // The final line start after a newline is a caret position, not a sortable record.
        if cmd == "sort" && b.text.ends_with('\n') && target_rows.end == b.lines.len() {
            target_rows.end -= 1;
            if target_rows.is_empty() {
                return true;
            }
        }
        let span = b.lines[target_rows.start]..b.line(target_rows.end - 1).end;
        let value = if cmd == "sort" {
            let mut lines: Vec<_> = target_rows.map(|r| &b.text[b.line(r)]).collect();
            lines.sort_unstable();
            lines.join(b.line_ending())
        } else if let Some(expr) = cmd.strip_prefix("s/") {
            let mut fields = expr.split('/');
            let from = fields.next().unwrap();
            let Some(to) = fields.next() else {
                return false;
            };
            if from.is_empty() {
                return false;
            }
            let count = if fields.next() == Some("g") {
                usize::MAX
            } else {
                1
            };
            target_rows
                .map(|r| b.text[b.line(r)].replacen(from, to, count))
                .collect::<Vec<_>>()
                .join(b.line_ending())
        } else {
            return false;
        };
        b.edit(span.clone(), &value);
        b.goto(span.start, false);
        true
    }
}
