//! UTF-8 source and byte offsets. Only edited tabs allocate a buffer.
use std::{
    collections::VecDeque,
    fs,
    io::{self, Write},
    ops::Range,
    path::Path,
};
use unicode_segmentation::UnicodeSegmentation;

// These positions are visible in Preview but lack a physical source line.
// Materialize the line with the first edit so motion never dirties the file.
#[derive(Clone, Copy)]
pub(super) enum VirtualLine {
    EmptyBody(usize),
    AfterFence(usize),
}

#[derive(Default)]
pub(super) struct Buffer {
    pub text: String,
    pub lines: Vec<usize>,
    pub head: usize,
    preferred_column: Option<usize>,
    pub anchor: usize,
    pub marked: Option<Range<usize>>,
    pub stale: bool,
    pub last_change: Option<(Range<usize>, bool)>,
    pub virtual_line: Option<VirtualLine>,
    saved: String,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    history_bytes: usize,
    revision: u64,
    saved_revision: u64,
    serial: u64,
}

struct Change {
    start: usize,
    old: String,
    new: String,
    before: u64,
    after: u64,
}

impl Buffer {
    pub fn new(text: String) -> Self {
        let mut lines = vec![0];
        lines.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self {
            saved: text.clone(),
            text,
            lines,
            ..Default::default()
        }
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved_revision
    }
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn row(&self, at: usize) -> usize {
        self.lines.partition_point(|&i| i <= at) - 1
    }
    pub fn line(&self, row: usize) -> Range<usize> {
        let start = self.lines[row];
        let end = self.lines.get(row + 1).map_or(self.text.len(), |&next| {
            let end = next - 1;
            if end > start && self.text.as_bytes()[end - 1] == b'\r' {
                end - 1
            } else {
                end
            }
        });
        start..end
    }

    pub fn previous_in(text: &str, at: usize) -> usize {
        text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }
    pub fn next_in(text: &str, at: usize) -> usize {
        at + text[at..].graphemes(true).next().map_or(0, str::len)
    }
    pub fn previous(&self) -> usize {
        Self::previous_in(&self.text, self.head)
    }
    pub fn next(&self) -> usize {
        Self::next_in(&self.text, self.head)
    }
    pub fn word_left(&self) -> usize {
        self.word_left_from(self.head)
    }
    pub fn word_left_from(&self, at: usize) -> usize {
        self.text[..at]
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }
    pub fn word_right(&self) -> usize {
        self.word_right_from(self.head)
    }
    pub fn word_right_from(&self, at: usize) -> usize {
        self.text[at..]
            .unicode_word_indices()
            .next()
            .map_or(self.text.len(), |(i, w)| at + i + w.len())
    }
    pub fn vertical(&self, delta: isize) -> usize {
        let row = self.row(self.head);
        let col = self.preferred_column.unwrap_or_else(|| self.column());
        self.offset_at(
            row.saturating_add_signed(delta).min(self.lines.len() - 1),
            col,
        )
    }

    pub fn column_at(&self, at: usize) -> usize {
        self.text[self.lines[self.row(at)]..at]
            .graphemes(true)
            .count()
    }

    pub fn offset_at(&self, row: usize, col: usize) -> usize {
        let dest = self.line(row);
        self.text[dest.clone()]
            .grapheme_indices(true)
            .nth(col)
            .map_or(dest.end, |(i, _)| dest.start + i)
    }

    fn column(&self) -> usize {
        self.column_at(self.head)
    }

    pub fn move_vertical(&mut self, delta: isize, extend: bool) {
        self.goto_vertical(self.vertical(delta), extend);
    }

    pub fn goto_vertical(&mut self, at: usize, extend: bool) {
        let column = self.preferred_column.unwrap_or_else(|| self.column());
        self.goto(at, extend);
        self.preferred_column = Some(column);
    }

    pub fn goto(&mut self, at: usize, extend: bool) {
        self.preferred_column = None;
        self.marked = None;
        self.head = at;
        if !extend {
            self.anchor = at;
        }
    }

    fn apply(&mut self, range: Range<usize>, insert: &str, revision: u64) {
        let lines_changed = self.text[range.clone()].contains('\n') || insert.contains('\n');
        self.last_change = Some((range.clone(), lines_changed));
        let first = self.row(range.start) + 1;
        let last = self.row(range.end) + 1;
        if insert.len() != range.len() {
            for offset in &mut self.lines[last..] {
                *offset = *offset - range.len() + insert.len();
            }
        }
        if first != last || insert.contains('\n') {
            self.lines.splice(
                first..last,
                insert.match_indices('\n').map(|(i, _)| range.start + i + 1),
            );
        }
        let end = range.start + insert.len();
        self.text.replace_range(range, insert);
        self.goto(end, false);
        self.revision = revision;
        self.stale = true;
    }

    pub fn edit(&mut self, range: Range<usize>, insert: &str) {
        if &self.text[range.clone()] == insert {
            self.goto(range.start + insert.len(), false);
            return;
        }
        if range.is_empty()
            && let Some(line) = self.virtual_line.take()
        {
            let nl = self.line_ending();
            match line {
                VirtualLine::EmptyBody(at) if at == range.start => {
                    self.edit(range, &format!("{insert}{nl}"));
                    self.goto(at + insert.len(), false);
                    return;
                }
                VirtualLine::AfterFence(at) if at == range.start => {
                    self.edit(range, &format!("{nl}{insert}"));
                    return;
                }
                _ => {}
            }
        }
        self.serial += 1;
        for c in self.redo.drain(..) {
            self.history_bytes -= c.old.len() + c.new.len();
        }
        self.history_bytes += range.len() + insert.len();
        self.undo.push_back(Change {
            start: range.start,
            old: self.text[range.clone()].into(),
            new: insert.into(),
            before: self.revision,
            after: self.serial,
        });
        while self.undo.len() > 4096
            || (self.history_bytes > 8 * 1024 * 1024 && self.undo.len() > 1)
        {
            let c = self.undo.pop_front().unwrap();
            self.history_bytes -= c.old.len() + c.new.len();
        }
        self.apply(range, insert, self.serial);
    }

    // Include inserted closing delimiters even when a deletion or selection
    // replacement changed the amount of original text after the caret.
    pub fn insertion_end(&self, mark: u64, start: usize) -> usize {
        let first = self.undo.partition_point(|edit| edit.after <= mark);
        self.undo
            .range(first..)
            .fold(start, |end, edit| {
                edit.start + edit.new.len() + end.saturating_sub(edit.start + edit.old.len())
            })
            .max(self.head)
    }

    pub fn history_mark(&self) -> u64 {
        self.serial
    }

    pub fn has_edits_since(&self, mark: u64) -> bool {
        self.undo.back().is_some_and(|e| e.after > mark)
    }

    // A Vim insertion arrives as separate IME commits. Join adjacent edits
    // without copying the document or crossing a save or cursor jump.
    pub fn join_typing(&mut self, mark: u64) {
        let start = self
            .undo
            .iter()
            .rposition(|c| c.after <= mark || c.after == self.saved_revision)
            .map_or(0, |i| i + 1);
        if start + 1 >= self.undo.len() {
            return;
        }
        let changes = self.undo.split_off(start);
        for change in changes {
            if let Some(prev) = self.undo.back_mut()
                && prev.after > mark
                && prev.after != self.saved_revision
                && change.start <= prev.start + prev.new.len()
                && change.start + change.old.len() >= prev.start
            {
                let p_start = prev.start;
                let p_end = p_start + prev.new.len();
                let c_start = change.start;
                let c_end = c_start + change.old.len();
                let left = p_start.saturating_sub(c_start);
                let right = c_end.saturating_sub(p_end);
                let inner_start = c_start.saturating_sub(p_start);
                let inner_end = c_end.min(p_end) - p_start;
                debug_assert_eq!(
                    &prev.new[inner_start..inner_end],
                    &change.old[left..change.old.len() - right]
                );
                self.history_bytes -=
                    prev.old.len() + prev.new.len() + change.old.len() + change.new.len();
                let mut old = String::with_capacity(left + prev.old.len() + right);
                old.push_str(&change.old[..left]);
                old.push_str(&prev.old);
                old.push_str(&change.old[change.old.len() - right..]);
                prev.old = old;
                prev.new.replace_range(inner_start..inner_end, &change.new);
                prev.start = p_start.min(c_start);
                prev.after = change.after;
                self.history_bytes += prev.old.len() + prev.new.len();
            } else {
                self.undo.push_back(change);
            }
        }
    }

    pub fn history(&mut self, redo: bool) {
        if redo {
            if let Some(c) = self.redo.pop() {
                self.apply(c.start..c.start + c.old.len(), &c.new, c.after);
                self.undo.push_back(c);
            }
        } else if let Some(c) = self.undo.pop_back() {
            self.apply(c.start..c.start + c.new.len(), &c.old, c.before);
            self.redo.push(c);
        }
    }

    pub fn utf16(&self, at: usize) -> usize {
        self.text[..at].encode_utf16().count()
    }
    pub fn bytes(text: &str, index: usize) -> usize {
        let mut n = 0;
        for (i, ch) in text.char_indices() {
            n += ch.len_utf16();
            if n > index {
                return i;
            }
        }
        text.len()
    }

    /// Write beside the destination so a failed write leaves the original intact.
    pub fn save(&mut self, path: &Path, create: bool) -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        tmp.write_all(self.text.as_bytes())?;
        if !create {
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(io::Error::other("Cannot replace this file. Use Save As."));
            }
            tmp.as_file().set_permissions(meta.permissions())?;
        }
        tmp.as_file().sync_all()?;
        if create {
            tmp.persist_noclobber(path)?;
        } else {
            if fs::read(path)? != self.saved.as_bytes() {
                return Err(io::Error::other(
                    "File changed on disk. Use Save As to keep both versions.",
                ));
            }
            tmp.persist(path)?;
        }
        self.saved.clone_from(&self.text);
        self.saved_revision = self.revision;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_lines_and_history() {
        let mut b = Buffer::new("a😀\r\nb\n".into());
        assert_eq!(b.line(0), 0..5);
        assert_eq!(b.utf16(5), 3);
        assert_eq!(Buffer::bytes(&b.text, 3), 5);
        b.goto(7, false);
        assert_eq!(b.word_left(), 0);
        assert_eq!(b.word_right(), 8);
        assert_eq!(b.previous(), 5);
        b.edit(1..8, "ñ\nxy");
        assert_eq!(b.lines, [0, 4, 7]);
        assert_eq!(b.text, "añ\nxy\n");
        assert_eq!(b.vertical(-1), 3);
        b.history(false);
        assert_eq!(b.text, "a😀\r\nb\n");
        assert_eq!(b.lines, [0, 7, 9]);
        assert!(!b.dirty());
        b.history(true);
        assert!(b.dirty());
        assert_eq!(b.text, "añ\nxy\n");
    }

    #[test]
    fn saves_and_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.md");
        let mut b = Buffer::new(String::new());
        b.edit(0..0, "# Hello");
        b.save(&path, true).unwrap();
        assert!(!b.dirty());
        b.history(false);
        b.edit(0..0, "other");
        assert!(b.dirty());
        assert!(b.save(&path, true).is_err());
        b.save(&path, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "other");
        fs::write(&path, "external").unwrap();
        b.edit(0..0, "!");
        assert!(b.save(&path, false).is_err());
        assert!(b.dirty());
        assert_eq!(fs::read_to_string(path).unwrap(), "external");
    }
}
