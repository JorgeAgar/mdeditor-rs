//! Text selection: where a selection starts and ends in a document, which
//! part of each text it covers, and the plain text it copies.
//!
//! GUI-free so the ordering, the copied text and the hit-testing rules can
//! be unit-tested without a window. `render.rs` builds the same keys while it
//! draws (see [`Key`]); `viewer.rs` turns mouse positions into [`Pos`]es.
//!
//! A position names a text by its place in the document tree, so a
//! selection survives scrolling: rows that are no longer drawn are still
//! covered, and copying reads the document model, not what's on screen.

use std::ops::Range;

use crate::markdown::{Block, Document};

/// A selectable text's place in the document tree: the index at each level
/// down to the block (or table cell) that holds it. Keys compare in reading
/// order (lexicographically, a parent before its children).
///
/// - A top-level block is `[block]`; a child of a quote, footnote or list
///   item appends its index (a list item appends the item's index first,
///   then the child's).
/// - Heading and paragraph text, and a whole code block, are the block's
///   own key. A code block split into several rows keeps one key, and
///   offsets count from the start of its code.
/// - A table cell appends the table row (0 for the header, `1 + i` for body
///   row `i`) and the cell's index.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(pub Vec<u32>);

/// A position between two characters: a byte offset into the text at `key`.
/// Positions order by key, then offset.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub key: Key,
    pub offset: usize,
}

/// A selection from `anchor` (where the mouse went down) to `head` (where
/// it is now). Either may come first in the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Pos,
    pub head: Pos,
    pub all: bool,
}

impl Selection {
    /// An empty selection at `pos`: a click that hasn't dragged yet.
    pub fn caret(pos: Pos) -> Self {
        Self {
            anchor: pos.clone(),
            head: pos,
            all: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Start and end, in document order.
    pub fn ordered(&self) -> (&Pos, &Pos) {
        if self.anchor <= self.head {
            (&self.anchor, &self.head)
        } else {
            (&self.head, &self.anchor)
        }
    }

    /// The selected part of `span`, a byte range of the text at `key`, or
    /// `None` when none of it is selected.
    pub fn range_in(&self, key: &Key, span: Range<usize>) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if *key < start.key || *key > end.key {
            return None;
        }
        let from = if *key == start.key { start.offset } else { 0 };
        let to = if *key == end.key {
            end.offset
        } else {
            usize::MAX
        };
        let range = from.max(span.start)..to.min(span.end);
        (range.start < range.end).then_some(range)
    }
}

/// One selectable text of a document, in reading order.
#[derive(Debug, PartialEq)]
pub struct Piece<'a> {
    pub key: Key,
    pub text: &'a str,
    /// What goes between the previous piece and this one when both are
    /// copied: `"\t"` between table cells, `"\n"` between table rows and
    /// list items, `"\n\n"` between other blocks. Empty for the first piece.
    sep: &'static str,
}

/// Every selectable text of `doc`, in reading order, with the keys
/// `render.rs` gives them. Images, diagrams, display math, list markers and
/// callout titles have no text to select.
pub fn pieces(doc: &Document) -> Vec<Piece<'_>> {
    let mut walk = Walk::default();
    walk.blocks(&doc.blocks);
    walk.out
}

/// Restrict selection remapping to the block containing the source line.
pub fn block_pieces(doc: &Document, block: usize) -> Vec<Piece<'_>> {
    let mut walk = Walk::default();
    walk.child(block, |w| w.block(&doc.blocks[block]));
    walk.out
}

#[derive(Default)]
struct Walk<'a> {
    out: Vec<Piece<'a>>,
    path: Vec<u32>,
    /// The separator for the next piece, from the shallowest container
    /// that went into a child since the last piece: that's the innermost
    /// container both pieces share. (A container going into its first
    /// child is always deeper than the one that moved on since the last
    /// piece, so it never wins.)
    pending: Option<(usize, &'static str)>,
}

impl<'a> Walk<'a> {
    fn next_child(&mut self, sep: &'static str) {
        let depth = self.path.len();
        if self.pending.is_none_or(|(d, _)| depth < d) {
            self.pending = Some((depth, sep));
        }
    }

    fn emit(&mut self, text: &'a str) {
        let sep = match (self.pending.take(), self.out.is_empty()) {
            (Some((_, sep)), false) => sep,
            _ => "",
        };
        self.out.push(Piece {
            key: Key(self.path.clone()),
            text,
            sep,
        });
    }

    fn child(&mut self, ix: usize, f: impl FnOnce(&mut Self)) {
        self.path.push(ix as u32);
        f(self);
        self.path.pop();
    }

    fn blocks(&mut self, blocks: &'a [Block]) {
        for (i, b) in blocks.iter().enumerate() {
            self.next_child("\n\n");
            self.child(i, |w| w.block(b));
        }
    }

    fn block(&mut self, block: &'a Block) {
        match block {
            Block::Heading { text, .. } | Block::Paragraph(text) => self.emit(&text.text),
            Block::Code { code, .. } => self.emit(code),
            Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => self.blocks(blocks),
            Block::List { items, .. } => {
                for (i, item) in items.iter().enumerate() {
                    self.next_child("\n");
                    self.child(i, |w| w.blocks(&item.blocks));
                }
            }
            Block::Table { header, rows, .. } => {
                for (r, cells) in std::iter::once(header).chain(rows).enumerate() {
                    self.next_child("\n");
                    self.child(r, |w| {
                        for (c, cell) in cells.iter().enumerate() {
                            w.next_child("\t");
                            w.child(c, |w| w.emit(&cell.text));
                        }
                    });
                }
            }
            Block::Images(_) | Block::Math(_) | Block::Mermaid(_) | Block::Rule => {}
        }
    }
}

/// Everything in `doc`, from the start of its first text to the end of its
/// last. `None` for a document without text.
pub fn select_all(doc: &Document) -> Option<Selection> {
    let all = pieces(doc);
    let (first, last) = (all.first()?, all.last()?);
    Some(Selection {
        anchor: Pos {
            key: first.key.clone(),
            offset: 0,
        },
        head: Pos {
            key: last.key.clone(),
            offset: last.text.len(),
        },
        all: true,
    })
}

/// The plain text `sel` covers in `doc`: each text's selected part, joined
/// by the separators of [`Piece`]. Texts outside the selection, and those
/// only touched at its ends (it starts at their end or ends at their
/// start), add nothing; an empty text inside it (a table cell) keeps its
/// place.
pub fn copy_text(doc: &Document, sel: &Selection) -> String {
    let parts: Vec<(&str, &str)> = pieces(doc)
        .into_iter()
        .map(|p| {
            let len = p.text.len();
            let range = sel.range_in(&p.key, 0..len).unwrap_or(len..len);
            let range = floor_boundary(p.text, range.start)..floor_boundary(p.text, range.end);
            (p.sep, &p.text[range])
        })
        .collect();
    let first = parts.iter().position(|(_, t)| !t.is_empty());
    let last = parts.iter().rposition(|(_, t)| !t.is_empty());
    let (Some(first), Some(last)) = (first, last) else {
        return String::new();
    };
    let mut out = String::new();
    for (i, (sep, text)) in parts[first..=last].iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        out.push_str(text);
    }
    out
}

/// `offset` moved back to a character boundary of `text` (and into it), so
/// a stale or odd position never splits a character.
pub fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut i = offset.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The next character boundary after `offset`, or the end of `text`.
pub fn next_boundary(text: &str, offset: usize) -> usize {
    let i = floor_boundary(text, offset);
    text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

/// The word around `offset` (letters, digits and `_`), for a double click.
/// Between a word and something else, the word wins; elsewhere it's the
/// single character after `offset`, or the one before it at the end.
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let i = floor_boundary(text, offset);
    let after = text[i..].chars().next();
    let before = text[..i].chars().next_back();
    if !after.is_some_and(is_word) && !before.is_some_and(is_word) {
        return match (after, before) {
            (Some(c), _) => i..i + c.len_utf8(),
            (None, Some(c)) => i - c.len_utf8()..i,
            (None, None) => i..i,
        };
    }
    let start = text[..i]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word(c))
        .last()
        .map_or(i, |(j, _)| j);
    let end = text[i..]
        .char_indices()
        .find(|&(_, c)| !is_word(c))
        .map_or(text.len(), |(j, _)| i + j);
    start..end
}

/// The line around `offset`, without its line break, for a triple click:
/// a line of a code block, or a paragraph up to its hard breaks.
pub fn line_at(text: &str, offset: usize) -> Range<usize> {
    let i = floor_boundary(text, offset);
    let start = text[..i].rfind('\n').map_or(0, |j| j + 1);
    let end = text[i..].find('\n').map_or(text.len(), |j| i + j);
    start..end
}

/// `y` moved inside the rows `top..bottom` (window pixels, `bottom`
/// excluded), so a mouse dragged above or below the document selects up to
/// the text visible at that edge, not the text drawn past it.
pub fn clamp_to_view(y: f32, top: f32, bottom: f32) -> f32 {
    y.clamp(top, bottom - 1.)
}

/// A text's bounds on screen, in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Where in the text [`pick`] chose a point falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    /// Level with the text: the character under or beside the point.
    Inside,
    /// Above all text: its start.
    Start,
    /// In the gap below it: its end.
    End,
}

/// Which of the drawn texts `rects` (in reading order) the point `(x, y)`
/// selects into. A text level with the point wins, the nearest one
/// sideways if several are (table cells). In a gap, it's the end of the
/// text whose bottom is nearest above (the last one in reading order on a
/// tie); above everything, the start of the topmost text.
pub fn pick(rects: &[Rect], x: f32, y: f32) -> Option<(usize, Snap)> {
    let level = rects
        .iter()
        .enumerate()
        .filter(|(_, r)| r.top <= y && y < r.bottom)
        .min_by(|(_, a), (_, b)| {
            let away = |r: &Rect| (r.left - x).max(x - r.right).max(0.);
            away(a).total_cmp(&away(b))
        });
    if let Some((ix, _)) = level {
        return Some((ix, Snap::Inside));
    }
    let above = rects
        .iter()
        .enumerate()
        .filter(|(_, r)| r.bottom <= y)
        .max_by(|(_, a), (_, b)| a.bottom.total_cmp(&b.bottom));
    if let Some((ix, _)) = above {
        return Some((ix, Snap::End));
    }
    rects
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.top.total_cmp(&b.top))
        .map(|(ix, _)| (ix, Snap::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    fn key(path: &[u32]) -> Key {
        Key(path.to_vec())
    }

    fn pos(path: &[u32], offset: usize) -> Pos {
        Pos {
            key: key(path),
            offset,
        }
    }

    fn sel(a: Pos, b: Pos) -> Selection {
        Selection {
            anchor: a,
            head: b,
            all: false,
        }
    }

    fn keys_and_texts(src: &str) -> Vec<(Vec<u32>, String, &'static str)> {
        let doc = parse(src);
        pieces(&doc)
            .into_iter()
            .map(|p| (p.key.0, p.text.to_owned(), p.sep))
            .collect()
    }

    #[test]
    fn pieces_follow_reading_order_with_tree_keys() {
        let src = "# Title\n\nPara one.\n\n![img](a.png)\n\n\
                   - a\n- b\n\n  nested para\n\n\
                   > quoted\n>\n> more\n\n\
                   | h1 | h2 |\n|---|---|\n| c1 | c2 |\n\n\
                   ```\ncode\n```\n\n$$x$$\n\n---\n\nNote[^1].\n\n[^1]: Foot.\n";
        let got = keys_and_texts(src);
        let want: Vec<(Vec<u32>, String, &str)> = vec![
            (vec![0], "Title".into(), ""),
            (vec![1], "Para one.".into(), "\n\n"),
            // Block 2 is the image, which has no text.
            (vec![3, 0, 0], "a".into(), "\n\n"),
            (vec![3, 1, 0], "b".into(), "\n"),
            (vec![3, 1, 1], "nested para".into(), "\n\n"),
            (vec![4, 0], "quoted".into(), "\n\n"),
            (vec![4, 1], "more".into(), "\n\n"),
            (vec![5, 0, 0], "h1".into(), "\n\n"),
            (vec![5, 0, 1], "h2".into(), "\t"),
            (vec![5, 1, 0], "c1".into(), "\n"),
            (vec![5, 1, 1], "c2".into(), "\t"),
            (vec![6], "code".into(), "\n\n"),
            // Math and the rule have no text either.
            (vec![9], "Note1.".into(), "\n\n"),
            (vec![10, 0], "Foot.".into(), "\n\n"),
        ];
        // The footnote reference's label is shown as text, so the exact
        // paragraph text comes from the parser.
        let note = parse(src);
        let Block::Paragraph(p) = &note.blocks[9] else {
            panic!("expected a paragraph, got {:?}", note.blocks[9]);
        };
        let mut want = want;
        want[12].1 = p.text.clone();
        assert_eq!(got, want);
        // Reading order is key order.
        let mut sorted = got.clone();
        sorted.sort();
        assert_eq!(got, sorted);
    }

    #[test]
    fn separators_come_from_the_innermost_shared_container() {
        // Between items of a nested list, the nested list decides; between
        // the last nested item and the next outer item, the outer list.
        let got = keys_and_texts("- a\n\n  - x\n  - y\n- b\n\nAfter.\n");
        let seps: Vec<_> = got
            .iter()
            .map(|(k, t, s)| (k.clone(), t.as_str(), *s))
            .collect();
        assert_eq!(
            seps,
            [
                (vec![0, 0, 0], "a", ""),
                (vec![0, 0, 1, 0, 0], "x", "\n\n"),
                (vec![0, 0, 1, 1, 0], "y", "\n"),
                (vec![0, 1, 0], "b", "\n"),
                (vec![1], "After.", "\n\n"),
            ]
        );
        // A leading block without text doesn't give the first piece one.
        let got = keys_and_texts("![i](a.png)\n\nText.\n");
        assert_eq!(got, [(vec![1], "Text.".to_string(), "")]);
        // Between items whose last block has no text, the list still
        // decides, not the item it left.
        let got = keys_and_texts("- a\n\n  ![i](x.png)\n- b\n");
        let seps: Vec<_> = got.iter().map(|(_, t, s)| (t.as_str(), *s)).collect();
        assert_eq!(seps, [("a", ""), ("b", "\n")]);
    }

    #[test]
    fn clamp_to_view_keeps_the_point_on_visible_rows() {
        assert_eq!(clamp_to_view(50., 10., 100.), 50.);
        assert_eq!(clamp_to_view(-30., 10., 100.), 10.);
        // The bottom edge itself is already below the last visible row.
        assert_eq!(clamp_to_view(100., 10., 100.), 99.);
        assert_eq!(clamp_to_view(500., 10., 100.), 99.);
    }

    #[test]
    fn range_in_clips_to_the_selection_and_the_span() {
        let s = sel(pos(&[1], 3), pos(&[3, 0], 2));
        // Before, after, and the texts at either end.
        assert_eq!(s.range_in(&key(&[0]), 0..10), None);
        assert_eq!(s.range_in(&key(&[4]), 0..10), None);
        assert_eq!(s.range_in(&key(&[1]), 0..10), Some(3..10));
        assert_eq!(s.range_in(&key(&[3, 0]), 0..10), Some(0..2));
        // Texts in between are covered whole, nested ones too.
        assert_eq!(s.range_in(&key(&[2]), 0..10), Some(0..10));
        assert_eq!(s.range_in(&key(&[3]), 0..10), Some(0..10));
        // A slice of a text (a code chunk) gets its part, in text offsets.
        assert_eq!(s.range_in(&key(&[1]), 5..8), Some(5..8));
        assert_eq!(s.range_in(&key(&[1]), 0..3), None);
        assert_eq!(s.range_in(&key(&[3, 0]), 1..5), Some(1..2));
        // Backwards is the same selection.
        let back = sel(s.head.clone(), s.anchor.clone());
        assert_eq!(back.ordered(), s.ordered());
        assert_eq!(back.range_in(&key(&[1]), 0..10), Some(3..10));
        // Within one text, and empty.
        let one = sel(pos(&[2], 6), pos(&[2], 1));
        assert_eq!(one.range_in(&key(&[2]), 0..10), Some(1..6));
        assert_eq!(one.range_in(&key(&[2]), 2..4), Some(2..4));
        let caret = Selection::caret(pos(&[2], 4));
        assert!(caret.is_empty());
        assert!(!one.is_empty());
        assert_eq!(caret.range_in(&key(&[2]), 0..10), None);
    }

    #[test]
    fn copy_joins_selected_parts_with_structural_separators() {
        let doc = parse(
            "# Title\n\nFirst para.\n\n- one\n- two\n\n| a | b |\n|---|---|\n| c | d |\n\n\
             ```\nlet x = 1;\nlet y = 2;\n```\n",
        );
        let all = select_all(&doc).unwrap();
        assert_eq!(
            copy_text(&doc, &all),
            "Title\n\nFirst para.\n\none\ntwo\n\na\tb\nc\td\n\nlet x = 1;\nlet y = 2;"
        );
        // From inside one text to inside another, either way round.
        let part = sel(pos(&[1], 6), pos(&[2, 1, 0], 2));
        assert_eq!(copy_text(&doc, &part), "para.\n\none\ntw");
        let back = sel(part.head.clone(), part.anchor.clone());
        assert_eq!(copy_text(&doc, &back), "para.\n\none\ntw");
        // Part of a code block.
        let code = sel(pos(&[4], 4), pos(&[4], 14));
        assert_eq!(copy_text(&doc, &code), "x = 1;\nlet");
        // Empty cells keep their place in the row.
        let doc = parse("| a | | c |\n|---|---|---|\n");
        assert_eq!(copy_text(&doc, &select_all(&doc).unwrap()), "a\t\tc");
    }

    #[test]
    fn copy_drops_texts_only_touched_at_the_ends() {
        let doc = parse("One.\n\nTwo.\n\nThree.\n");
        // From the end of "One." to the start of "Three.": just "Two.".
        let s = sel(pos(&[0], 4), pos(&[2], 0));
        assert_eq!(copy_text(&doc, &s), "Two.");
        // Nothing selected, or a caret.
        assert_eq!(copy_text(&doc, &Selection::caret(pos(&[1], 2))), "");
        let s = sel(pos(&[0], 4), pos(&[1], 0));
        assert_eq!(copy_text(&doc, &s), "");
        // A document without text has nothing to select.
        assert_eq!(select_all(&parse("![i](a.png)\n\n---\n")), None);
    }

    #[test]
    fn copy_never_splits_a_character() {
        // Stale offsets (the text changed) are clamped, and moved back to a
        // character boundary.
        let doc = parse("héllo wörld\n");
        let s = sel(pos(&[0], 0), pos(&[0], 99));
        assert_eq!(copy_text(&doc, &s), "héllo wörld");
        // Offset 2 is inside "é": the start moves back to before it.
        let s = sel(pos(&[0], 2), pos(&[0], 99));
        assert_eq!(copy_text(&doc, &s), "éllo wörld");
        let s = sel(pos(&[0], 0), pos(&[0], 9));
        assert_eq!(copy_text(&doc, &s), "héllo w");
        assert_eq!(floor_boundary("é", 1), 0);
        assert_eq!(floor_boundary("é", 2), 2);
        assert_eq!(floor_boundary("é", 7), 2);
        assert_eq!(next_boundary("aé", 0), 1);
        assert_eq!(next_boundary("aé", 1), 3);
        assert_eq!(next_boundary("aé", 2), 3);
        assert_eq!(next_boundary("aé", 3), 3);
    }

    #[test]
    fn word_and_line_ranges() {
        let t = "let foo_bar = über(1);\nnext line";
        assert_eq!(&t[word_at(t, 5)], "foo_bar");
        // Right after a word still picks it.
        assert_eq!(&t[word_at(t, 11)], "foo_bar");
        assert_eq!(&t[word_at(t, 4)], "foo_bar");
        assert_eq!(&t[word_at(t, 15)], "über");
        // Between two non-word characters: the one after.
        assert_eq!(&t[word_at(t, 12)], "=");
        assert_eq!(&t[word_at(t, 13)], " ");
        assert_eq!(&t[word_at(t, 0)], "let");
        assert_eq!(&t[word_at(t, t.len())], "line");
        assert_eq!(word_at("a  ", 3), 2..3);
        assert_eq!(word_at("", 0), 0..0);
        assert_eq!(&t[line_at(t, 5)], "let foo_bar = über(1);");
        assert_eq!(&t[line_at(t, 23)], "let foo_bar = über(1);");
        assert_eq!(&t[line_at(t, 24)], "next line");
        assert_eq!(&t[line_at(t, t.len())], "next line");
        assert_eq!(line_at("a\n", 2), 2..2);
    }

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn pick_prefers_text_level_with_the_point() {
        // Two paragraphs, then a table row of two cells.
        let rects = [
            rect(0., 0., 100., 20.),
            rect(0., 40., 100., 60.),
            rect(0., 80., 50., 100.),
            rect(60., 80., 100., 120.),
        ];
        assert_eq!(pick(&rects, 10., 10.), Some((0, Snap::Inside)));
        // Beside a text, still level with it.
        assert_eq!(pick(&rects, 500., 50.), Some((1, Snap::Inside)));
        assert_eq!(pick(&rects, -5., 50.), Some((1, Snap::Inside)));
        // Cells: the nearest one sideways.
        assert_eq!(pick(&rects, 20., 90.), Some((2, Snap::Inside)));
        assert_eq!(pick(&rects, 58., 90.), Some((3, Snap::Inside)));
        assert_eq!(pick(&rects, 52., 90.), Some((2, Snap::Inside)));
        // Below the short cell, the taller one is level.
        assert_eq!(pick(&rects, 20., 110.), Some((3, Snap::Inside)));
        // The gap between paragraphs ends the one above.
        assert_eq!(pick(&rects, 10., 30.), Some((0, Snap::End)));
        assert_eq!(pick(&rects, 10., 20.), Some((0, Snap::End)));
        // Below everything: the end of the lowest.
        assert_eq!(pick(&rects, 10., 500.), Some((3, Snap::End)));
        // Above everything: the start of the topmost.
        assert_eq!(pick(&rects[1..], 10., 5.), Some((0, Snap::Start)));
        assert_eq!(pick(&[], 0., 0.), None);
        // Equal bottoms in a gap: the later one in reading order.
        let row = [rect(0., 0., 50., 20.), rect(60., 0., 100., 20.)];
        assert_eq!(pick(&row, 10., 30.), Some((1, Snap::End)));
    }
}
