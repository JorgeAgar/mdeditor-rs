//! Keep the editable part of a fenced block aligned with its preview chunk.
use super::*;
use crate::{highlight, rows::Row};
use std::{ops::Range, rc::Rc};

#[derive(Clone)]
pub(super) struct Code {
    pub block: usize,
    pub first: bool,
    pub last: bool,
    pub lang: String,
    pub tokens: Rc<Vec<highlight::Highlight>>,
    pub missing_line: bool,
    // Keep a just-typed closing delimiter editable until the caret leaves it.
    pub closing: Option<usize>,
}

// A cheap invalidation check only. The Markdown parser decides whether
// the marker, run length and indentation match the opening fence.
pub(super) fn possible_closer(b: &buffer::Buffer, changed: Range<usize>) -> bool {
    (b.row(changed.start)..=b.row(changed.end)).any(|row| {
        let line = b.text[b.line(row)].trim();
        line.len() >= 3 && (line.bytes().all(|c| c == b'`') || line.bytes().all(|c| c == b'~'))
    })
}

impl Code {
    pub fn refresh(&mut self, raw: &str) {
        let normalized;
        let text = if raw.contains('\r') {
            normalized = raw.replace("\r\n", "\n");
            &normalized
        } else {
            raw
        };
        self.tokens = Rc::new(highlight::highlight(&self.lang, text));
    }
}

impl Tab {
    pub(super) fn code_body(&self, ix: usize) -> Option<(Range<usize>, Code)> {
        let b = &self.editor.as_ref()?.buffer;
        let (block, part) = self.rows.block_and_offset(ix)?;
        let Block::Code { lang, code, .. } = &self.doc.blocks[block] else {
            return None;
        };
        let opening = self.source_line(b, ix - part);
        let marker = b.text[b.line(opening)]
            .trim_start_matches('\u{feff}')
            .trim_start();
        if !marker.starts_with("```") && !marker.starts_with("~~~") {
            return None;
        }
        let (first, last, count) = match self.rows[ix] {
            Row::CodeChunk {
                first, last, lines, ..
            } => (first, last, usize::from(lines)),
            _ => (true, true, 1 + code.bytes().filter(|&c| c == b'\n').count()),
        };
        let line = self.source_line(b, ix) + usize::from(first);
        let start = *b.lines.get(line)?;
        // With adjacent fences the first keystroke must also create a line.
        let missing_line = code.is_empty() && !b.text[b.line(line)].trim().is_empty();
        let end = if missing_line {
            start
        } else {
            b.line((line + count - 1).min(b.lines.len() - 1)).end
        };
        Some((
            start..end,
            Code {
                block,
                first,
                last,
                lang: lang.clone(),
                tokens: Default::default(),
                missing_line,
                closing: None,
            },
        ))
    }
}
