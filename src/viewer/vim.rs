//! Optional Normal-mode navigation. Reuse the editor's movement rules for
//! live rows, fenced code and table cells. Insert mode uses normal text input.
use super::*;
use gpui::Keystroke;
use unicode_segmentation::UnicodeSegmentation;

impl Viewer {
    pub(super) fn vim_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = k.modifiers;
        let key = k.key.as_str();
        if !self.vim_enabled() || m.control || m.platform || m.alt {
            return false;
        }
        if self.vim_insert {
            if key != "escape" {
                return false;
            }
            self.vim_insert = false;
            if let Some(ed) = self.editor() {
                let b = &mut ed.buffer;
                let start = ed
                    .live
                    .as_ref()
                    .filter(|l| l.cell.is_some())
                    .map_or_else(|| b.line(b.row(b.head)).start, |l| l.range.start);
                b.goto(b.previous().max(start), false);
                self.reveal_caret();
            }
            return true;
        }
        let g = std::mem::take(&mut self.pending_g);
        if matches!(
            key,
            "escape" | "up" | "down" | "left" | "right" | "pageup" | "pagedown" | "home" | "end"
        ) {
            return false;
        }
        if key == "g" && !m.shift && !g {
            self.pending_g = true;
            return true;
        }
        if !matches!(
            key,
            "h" | "j" | "k" | "l" | "0" | "$" | "4" | "w" | "b" | "g" | "i" | "a"
        ) {
            return true;
        }
        self.begin_typing(cx);
        let Some(ed) = self.editor() else { return true };
        if ed.live.as_ref().is_some_and(|l| l.grid.is_some()) {
            return true;
        }
        let b = &mut ed.buffer;
        let line = ed
            .live
            .as_ref()
            .filter(|l| l.cell.is_some())
            .map_or_else(|| b.line(b.row(b.head)), |l| l.range.clone());
        let at = match (key, m.shift) {
            ("h" | "j" | "k" | "l", false) => {
                let arrow = match key {
                    "h" => "left",
                    "j" => "down",
                    "k" => "up",
                    _ => "right",
                };
                if key == "h" && b.head == line.start || key == "l" && b.next() >= line.end {
                    return true;
                }
                self.editor_key(arrow, gpui::Modifiers::default(), window, cx);
                return true;
            }
            ("g", false) => 0,
            ("g", true) => b.line(b.row(b.text.len())).start,
            ("0", false) => line.start,
            ("$", _) | ("4", true) => b.text[line.clone()]
                .grapheme_indices(true)
                .next_back()
                .map_or(line.start, |(i, _)| line.start + i),
            ("w", false) => {
                let next = b.text[b.head..]
                    .unicode_word_indices()
                    .find(|(i, _)| *i > 0)
                    .map_or(b.text.len(), |(i, _)| b.head + i);
                if ed.live.as_ref().is_some_and(|l| l.cell.is_some()) {
                    next.min(line.end)
                } else {
                    next
                }
            }
            ("b", false) => {
                if ed.live.as_ref().is_some_and(|l| l.cell.is_some()) {
                    b.word_left().max(line.start)
                } else {
                    b.word_left()
                }
            }
            ("i", true) => {
                line.start + b.text[line.clone()].len() - b.text[line.clone()].trim_start().len()
            }
            ("i", false) => b.head,
            ("a", true) => line.end,
            ("a", false) => b.next().min(line.end),
            _ => return true,
        };
        b.goto(at, false);
        self.vim_insert = matches!(key, "i" | "a");
        self.reveal_caret();
        true
    }
}
