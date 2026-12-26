//! A reversible display of the active Markdown row. Hidden delimiters consume
//! no display bytes. Input, history and IME offsets always refer to the source.
use super::*;
use gpui::{FontStyle, HighlightStyle, StrikethroughStyle, UnderlineStyle};
use markdown::{BOLD, CODE, EditSpan, ITALIC, LINK, STRIKE};
use std::ops::Range;

#[derive(Default)]
pub(super) struct DisplayText {
    pub text: String,
    hidden: Vec<Range<usize>>,
    // Hidden tails of atomic cell tokens (`<br>`, `\|`) that belong to the
    // preceding visible character and must never be split by `source_before_marker`.
    atomic: Vec<Range<usize>>,
    styles: Vec<(Range<usize>, u8)>,
    removed: Vec<usize>,
    // Display byte positions of each quote bar and its logical line end.
    pub bars: Vec<(usize, usize)>,
}

const MARKER: u8 = 1 << 5;
const HIDDEN_QUOTE: u8 = 1 << 6;
pub(super) fn cell_br_ranges(raw: &str, spans: &[markdown::EditSpan]) -> Vec<Range<usize>> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1].eq_ignore_ascii_case(&b'b')
            && bytes[i + 2].eq_ignore_ascii_case(&b'r')
        {
            let mut j = i + 3;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'>' {
                let end = j + 1;
                let in_code = spans
                    .iter()
                    .any(|s| s.style == markdown::CODE && s.outer.start <= i && end <= s.outer.end);
                if !in_code {
                    out.push(i..end);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

impl DisplayText {
    pub fn code(raw: &str) -> Self {
        let mut out = Self::default();
        for (i, _) in raw.match_indices("\r\n") {
            // The displayed line break starts at CR. Map the following
            // caret position past LF so a click can never split the pair.
            out.hidden.push(i + 1..i + 2);
            out.removed.push(out.hidden.len());
        }
        out.text = raw.replace("\r\n", "\n");
        out
    }

    pub fn new(raw: &str, spans: &[EditSpan], focus: Option<Range<usize>>, prefix: usize) -> Self {
        Self::build(raw, spans, focus, prefix, false)
    }

    pub fn cell(raw: &str, spans: &[EditSpan], focus: Option<Range<usize>>) -> Self {
        Self::build(raw, spans, focus, 0, true)
    }

    fn build(
        raw: &str,
        spans: &[EditSpan],
        focus: Option<Range<usize>>,
        prefix: usize,
        cell: bool,
    ) -> Self {
        let mut out = Self::default();
        let mut changes = Vec::new();
        if prefix > 0 {
            out.hidden.push(0..prefix);
        }
        let mut bars = Vec::new();
        let brs = if cell {
            cell_br_ranges(raw, spans)
        } else {
            Vec::new()
        };
        let pipes: Vec<usize> = if cell {
            raw.match_indices(r"\|").map(|(i, _)| i).collect()
        } else {
            Vec::new()
        };
        if cell {
            for r in &brs {
                out.hidden.push(r.start + 1..r.end);
                out.atomic.push(r.start + 1..r.end);
            }
            for &i in &pipes {
                // Keep `\` as the displayed position (replaced with `|`) and hide
                // `|`, matching `<br>`, so `source()` never lands between `\` and `|`.
                out.hidden.push(i + 1..i + 2);
                out.atomic.push(i + 1..i + 2);
            }
            out.atomic.sort_unstable_by_key(|r| r.start);
        } else if raw.contains('>') || raw.contains("\r\n") {
            let mut start = 0;
            for line in raw.split('\n') {
                let end = start + line.len();
                let bar_end = if line.ends_with('\r') { end - 1 } else { end };
                let quote = commands::quote_prefix(line);
                if !quote.is_empty() {
                    if let Some(focus) = &focus {
                        // Reserve identical marker widths as the caret moves.
                        let active = focus.start <= end && focus.end >= start;
                        let style = if active { MARKER } else { HIDDEN_QUOTE };
                        changes.push((start, style, true));
                        changes.push((start + quote.len(), style, false));
                        for (i, _) in quote.match_indices('>') {
                            bars.push((start + i, bar_end));
                            if active {
                                break;
                            }
                        }
                    } else {
                        out.hidden.push(start..start + quote.len());
                    }
                }
                if line.ends_with('\r') && end < raw.len() {
                    // Let the displayed break start at CR. Clicking the
                    // end of the line must never split the CRLF pair.
                    out.hidden.push(end..end + 1);
                }
                start = end + 1;
            }
        }
        for span in spans {
            let show = focus
                .as_ref()
                .is_some_and(|r| r.start < span.outer.end && r.end > span.outer.start);
            for marker in [
                span.outer.start..span.inner.start,
                span.inner.end..span.outer.end,
            ] {
                if marker.is_empty() {
                    continue;
                }
                if show {
                    changes.push((marker.start, MARKER, true));
                    changes.push((marker.end, MARKER, false));
                } else {
                    out.hidden.push(marker);
                }
            }
            if !span.inner.is_empty() {
                changes.push((span.inner.start, span.style, true));
                changes.push((span.inner.end, span.style, false));
            }
        }
        out.hidden.sort_unstable_by_key(|r| r.start);
        // Normalize adjacent delimiters and any overlapping syntax before
        // computing cumulative offsets. Lookups stay logarithmic on long rows.
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(out.hidden.len());
        for range in out.hidden.drain(..) {
            if let Some(last) = merged.last_mut()
                && range.start <= last.end
            {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range)
            }
        }
        out.hidden = merged;
        let mut from = 0;
        out.text.reserve(raw.len() + 1);
        for skip in &out.hidden {
            if from < skip.start {
                out.text.push_str(&raw[from..skip.start]);
            }
            from = skip.end;
            out.removed.push(from - out.text.len());
        }
        out.text.push_str(&raw[from..]);
        if out.text.contains(['\r', '\t']) {
            out.text = out.text.replace('\r', "\n").replace('\t', " ");
        }
        if cell {
            for r in &brs {
                if !out.hidden.iter().any(|h| h.contains(&r.start)) {
                    let pos = out.display(r.start);
                    if out.text[pos..].starts_with('<') {
                        out.text.replace_range(pos..pos + 1, "\n");
                    }
                }
            }
            for &i in &pipes {
                if !out.hidden.iter().any(|h| h.contains(&i)) {
                    let pos = out.display(i);
                    if out.text[pos..].starts_with('\\') {
                        out.text.replace_range(pos..pos + 1, "|");
                    }
                }
            }
        }
        for (start, end) in bars {
            out.bars.push((out.display(start), out.display(end)));
        }
        changes.sort_unstable();
        if !cell && let Some((bom, hashes)) = atx_heading(raw) {
            out.styles
                .push((out.display(bom)..out.display(bom + hashes), MARKER));
        }
        let mut counts = [0usize; 7];
        let mut style = 0;
        let mut start = 0;
        for (offset, bit, on) in changes {
            let end = out.display(offset);
            if style != 0 && start < end {
                out.styles.push((start..end, style));
            }
            let n = &mut counts[bit.trailing_zeros() as usize];
            if on {
                *n += 1;
                style |= bit;
            } else {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    style &= !bit;
                }
            }
            start = end;
        }
        out
    }

    pub fn display(&self, at: usize) -> usize {
        let n = self.hidden.partition_point(|r| r.start < at);
        if n == 0 {
            return at;
        }
        let last = &self.hidden[n - 1];
        at.max(last.end) - self.removed[n - 1]
    }

    pub fn source(&self, at: usize) -> usize {
        let mut pos = at.min(self.text.len());
        for skip in &self.hidden {
            if skip.start > pos {
                break;
            }
            pos += skip.len();
        }
        pos
    }

    /// Maps a display offset to a source offset, stopping before any hidden
    /// formatting or link marker starting at `at`, while still advancing past
    /// hidden tails of atomic cell tokens (`<br>`, `\|`).
    pub fn source_before_marker(&self, at: usize) -> usize {
        let mut pos = at.min(self.text.len());
        for skip in &self.hidden {
            if skip.start > pos {
                break;
            }
            if skip.start == pos {
                if let Some(a) = self.atomic.iter().find(|a| a.start == pos) {
                    pos = a.end;
                }
                break;
            }
            pos += skip.len();
        }
        pos
    }

    pub fn highlights(
        &self,
        theme: Theme,
        sel: Range<usize>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut runs = Vec::new();
        let mut emit = |r: Range<usize>, bits: u8| {
            let selected = sel.start < r.end && sel.end > r.start;
            if r.is_empty() || (bits == 0 && !selected) {
                return;
            }
            let link = bits & LINK != 0;
            let style = HighlightStyle {
                fade_out: (bits & HIDDEN_QUOTE != 0).then_some(1.),
                color: if bits & MARKER != 0 {
                    Some(theme.muted)
                } else if link {
                    Some(theme.link)
                } else {
                    None
                },
                font_weight: (bits & BOLD != 0).then_some(FontWeight::BOLD),
                font_style: (bits & ITALIC != 0).then_some(FontStyle::Italic),
                background_color: if selected {
                    Some(theme.selection)
                } else {
                    (bits & CODE != 0).then_some(theme.code_bg)
                },
                underline: link.then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(theme.link),
                    wavy: false,
                }),
                strikethrough: (bits & STRIKE != 0).then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(theme.fg),
                }),
            };
            runs.push((r, style));
        };
        let mut prev = 0;
        for (range, bits) in &self.styles {
            emit(prev.max(sel.start)..range.start.min(sel.end), 0);
            let a = sel.start.clamp(range.start, range.end);
            let b = sel.end.clamp(range.start, range.end);
            emit(range.start..a, *bits);
            emit(a..b, *bits);
            emit(b..range.end, *bits);
            prev = range.end;
        }
        emit(prev.max(sel.start)..sel.end, 0);
        runs
    }
}

/// If `raw` starts with an optional UTF-8 BOM followed by 1–6 `#` characters
/// and an ASCII space or tab, returns `(bom_len, hash_count)`.
pub(super) fn atx_heading(raw: &str) -> Option<(usize, usize)> {
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let bom = raw.len() - body.len();
    let hashes = body.bytes().take_while(|&b| b == b'#').count();
    ((1..=6).contains(&hashes) && body[hashes..].starts_with([' ', '\t'])).then_some((bom, hashes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_syntax_maps_display_hits_to_unicode_source() {
        let raw = "- **é and *β*** [site](https://example.org) `λ`";
        let spans = markdown::edit_spans(raw);
        let display = DisplayText::new(raw, &spans, None, 2);
        assert_eq!(display.text, "é and β site λ");
        for (i, c) in display.text.char_indices() {
            let j = display.source(i);
            assert_eq!(display.display(j), i);
            assert_eq!(raw[j..].chars().next(), Some(c));
        }
        assert_eq!(display.source(display.text.len()), raw.len());
        assert_eq!(display.display(raw.len()), display.text.len());
        let at = raw.find('β').unwrap();
        let active = DisplayText::new(raw, &spans, Some(at..at), 2);
        assert_eq!(active.text, "**é and *β*** site λ");
        let runs = active.highlights(Theme::light(), 0..0);
        let (_, style) = runs
            .iter()
            .find(|(range, _)| range.contains(&active.display(at)))
            .unwrap();
        assert_eq!(style.font_weight, Some(FontWeight::BOLD));
        assert_eq!(style.font_style, Some(FontStyle::Italic));
    }

    #[test]
    fn active_link_and_selection_use_display_offsets() {
        let raw = "**short** and [label](target)";
        let pos = raw.find("label").unwrap();
        let shown = DisplayText::new(raw, &markdown::edit_spans(raw), Some(pos..pos + 5), 0);
        assert_eq!(shown.text, "short and [label](target)");
        let range = shown.display(pos)..shown.display(pos + 5);
        assert_eq!(&shown.text[range.clone()], "label");
        let runs = shown.highlights(Theme::dark(), range.clone());
        assert!(runs.iter().any(|(r, s)| *r == range
            && s.background_color == Some(Theme::dark().selection)
            && s.underline.is_some()));
    }

    #[test]
    fn strike_and_delimiters_have_distinct_styles() {
        let raw = "~~removed~~";
        let shown = DisplayText::new(raw, &markdown::edit_spans(raw), Some(4..4), 0);
        for theme in [Theme::dark(), Theme::light()] {
            let runs = shown.highlights(theme, 0..0);
            assert_eq!(runs[0].0, 0..2);
            assert_eq!(runs[0].1.color, Some(theme.muted));
            assert!(runs[1].1.strikethrough.is_some());
            assert_eq!(runs[2].1.color, Some(theme.muted));
        }
    }

    #[test]
    fn tab_separated_atx_heading_styles_marker() {
        let raw = "##\tTitle";
        let shown = DisplayText::new(raw, &markdown::edit_spans(raw), Some(3..3), 0);
        assert_eq!(atx_heading(raw), Some((0, 2)));
        assert_eq!(atx_heading("\u{feff}#\tTitle"), Some((3, 1)));
        assert_eq!(atx_heading("#######\tTitle"), None);
        let runs = shown.highlights(Theme::light(), 0..0);
        assert!(
            runs.iter()
                .any(|(r, s)| *r == (0..2) && s.color == Some(Theme::light().muted)),
            "expected muted marker style for tab-separated heading: {runs:?}"
        );
        let cell = DisplayText::cell(raw, &markdown::edit_spans(raw), Some(3..3));
        assert!(
            cell.highlights(Theme::light(), 0..0).is_empty(),
            "table cells must not style ATX heading markers"
        );
    }

    #[test]
    fn empty_link_label_does_not_leak_link_style() {
        let raw = "[](https://example.org) and **bold**";
        let spans = markdown::edit_spans(raw);
        for focus in [None, Some(1..1)] {
            let shown = DisplayText::new(raw, &spans, focus, 0);
            let runs = shown.highlights(Theme::light(), 0..0);
            assert!(
                runs.iter().all(|(_, s)| s.underline.is_none()),
                "empty link leaked underline style: {runs:?}"
            );
        }
    }

    #[test]
    fn cell_escaped_pipe_and_formatted_markers_map_safely() {
        // #81: `\|` keeps `\` as its display slot so source() never splits `\` and `|`.
        let raw = r"a\|b";
        let cell = DisplayText::cell(raw, &markdown::edit_spans(raw), None);
        assert_eq!(cell.text, "a|b");
        assert_eq!(cell.source(0), 0);
        assert_eq!(cell.source(1), 1);
        assert_eq!(cell.source(2), 3);
        assert_eq!(cell.source(3), 4);
        assert_eq!(cell.source_before_marker(1), 1);
        assert_eq!(cell.source_before_marker(2), 3);

        // #82: source_before_marker stops before closing markers while advancing past atomic tails.
        let bold = "**bold** next";
        let d = DisplayText::cell(bold, &markdown::edit_spans(bold), None);
        assert_eq!(d.text, "bold next");
        assert_eq!(d.source(0), 2);
        assert_eq!(d.source_before_marker(4), 6);
        assert_eq!(d.source(4), 8);

        let link = "[example](https://example.com) ok";
        let d = DisplayText::cell(link, &markdown::edit_spans(link), None);
        assert_eq!(d.text, "example ok");
        assert_eq!(d.source(0), 1);
        assert_eq!(d.source_before_marker(7), 8);

        let pipe_in_bold = r"**a\|** next";
        let d = DisplayText::cell(pipe_in_bold, &markdown::edit_spans(pipe_in_bold), None);
        assert_eq!(d.text, "a| next");
        assert_eq!(d.source(0), 2);
        assert_eq!(d.source_before_marker(1), 3);
        assert_eq!(d.source_before_marker(2), 5);
        assert_eq!(d.source(2), 7);
    }
}
