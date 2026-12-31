//! Vim state belongs to the document. Only the unnamed register crosses tabs.
mod motion;
mod visual;
use super::{buffer::Buffer, *};
use gpui::Keystroke;
use motion::{first, last, next, target};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default, Clone, Copy, PartialEq)]
enum Kind {
    #[default]
    Char,
    Line,
    Block,
}

#[derive(Default)]
pub(super) struct Register {
    crlf: bool,
    text: String,
    kind: Kind,
}

#[derive(Clone, Copy)]
struct Selection {
    kind: Kind,
    anchor: usize,
}

#[derive(Default)]
pub(super) struct State {
    visual: Option<Selection>,
    saved: Option<(Selection, usize)>,
    command: Option<String>,
    pub(super) pending: String,
    count: usize,
    insert: Option<Insertion>,
    history_mark: u64,
    replace: bool,
    repeat: String,
    repeat_selection: Option<visual::Shape>,
    typed: String,
    after_caret: usize,
    block_rows: usize,
}

struct Insertion {
    start: usize,
    mark: u64,
}

impl Insertion {
    fn new(b: &Buffer, start: usize) -> Self {
        Self {
            start,
            mark: b.history_mark(),
        }
    }
}

impl State {
    pub(super) fn normal(&self) -> bool {
        self.insert.is_none()
    }
    pub(super) fn visual(&self) -> bool {
        self.visual.is_some()
    }

    pub(super) fn display_ranges(
        &self,
        b: &Buffer,
        range: Range<usize>,
        display: &inline::DisplayText,
    ) -> Vec<Range<usize>> {
        let first = b.row(range.start);
        let last = if self.visual.is_some_and(|s| s.kind == Kind::Block) {
            b.row(range.end)
        } else {
            first
        };
        (first..=last)
            .filter_map(|row| {
                let sel = self.selection(b, row);
                let local =
                    |at: usize| display.display(at.clamp(range.start, range.end) - range.start);
                let visible = local(sel.start)..local(sel.end);
                (!visible.is_empty()).then_some(visible)
            })
            .collect()
    }

    pub(super) fn replacing(&self) -> bool {
        self.replace
    }
    pub(super) fn label(&self) -> String {
        if let Some(cmd) = &self.command {
            return format!(
                ":{}{cmd}▏",
                if self.visual.is_some() { "'<,'>" } else { "" }
            );
        }
        match self.visual.map(|v| v.kind) {
            Some(Kind::Char) => "VISUAL",
            Some(Kind::Line) => "VISUAL LINE",
            Some(Kind::Block) => "VISUAL BLOCK",
            None if self.replace => "REPLACE",
            None if self.insert.is_some() => "INSERT",
            None => "NORMAL",
        }
        .into()
    }

    pub(super) fn reset_insert(&mut self, b: &Buffer) {
        if self.insert.is_some() {
            self.insert = Some(Insertion::new(b, b.selection().start));
        }
    }

    /// Cancel transient modal inputs (command bar, pending operator, count)
    /// and any visual selection when the user clicks with the mouse.
    pub(super) fn cancel_transient(&mut self, b: &Buffer) {
        self.command = None;
        self.pending.clear();
        self.count = 0;
        self.leave_visual(b);
    }

    pub(super) fn escape(&mut self, b: &mut Buffer, live: Option<&live::Live>) -> bool {
        let active = !self.pending.is_empty()
            || self.count != 0
            || self.command.is_some()
            || self.visual.is_some()
            || self.insert.is_some()
            || self.replace;
        self.pending.clear();
        self.count = 0;
        self.command = None;
        self.leave_visual(b);
        if let Some(Insertion { start, mark }) = self.insert.take() {
            // Pair insertion can leave newly inserted text after the caret.
            let end = b.insertion_end(mark, start);
            self.typed = if b.has_edits_since(mark) {
                b.text.get(start..end).unwrap_or_default().to_owned()
            } else {
                String::new()
            };
            self.after_caret = (end - b.head).min(self.typed.len());
            if self.block_rows > 0 {
                self.finish_block(b, start);
                self.block_rows = 0;
            }
            b.join_typing(self.history_mark);
            self.replace = false;
            if b.virtual_line.is_none() {
                if let Some(l) = live.filter(|l| l.cell.is_some()) {
                    let range = l.current_range(b);
                    b.goto(table::Cell::step(b, &range, b.head, true), false);
                } else {
                    let floor = b.lines[b.row(b.head)];
                    b.goto(b.previous().max(floor), false);
                }
            }
        }
        active
    }

    fn run(
        &mut self,
        b: &mut Buffer,
        key: &str,
        page: isize,
        reg: &mut Register,
        live: Option<&live::Live>,
    ) {
        if key == "." {
            if !self.repeat.is_empty() {
                let typed = self.typed.clone();
                let after_caret = self.after_caret;
                if let Some(shape) = self.repeat_selection {
                    self.restore_shape(b, shape);
                }
                self.run(b, &self.repeat.clone(), page, reg, live);
                if self.insert.is_some() {
                    let range = overwrite(b, &typed, self.replace);
                    if let Some(l) = live.filter(|l| l.cell.is_some()) {
                        let cell_range = l.current_range(b);
                        let (encoded, pad_pipe) =
                            table::cell_input(b, cell_range.start, &range, &typed);
                        if pad_pipe {
                            b.edit(range, &format!("{encoded} "));
                            b.goto(b.head - 1 - after_caret.min(encoded.len()), false);
                        } else {
                            b.edit(range, &encoded);
                            b.goto(b.head - after_caret.min(encoded.len()), false);
                        }
                    } else {
                        b.edit(range, &typed);
                        b.goto(b.head - after_caret, false);
                    }
                    self.escape(b, live);
                }
            }
            return;
        }
        if b.virtual_line.is_some() {
            match key {
                ":" => {
                    self.command = Some(String::new());
                    return;
                }
                "g" | "d" | "c" | "y" | "r" => {
                    self.pending = key.into();
                    return;
                }
                "u" | "ctrl-r" => {
                    b.history(key == "ctrl-r");
                    b.goto(b.head.min(last(b, b.row(b.head))), false);
                    return;
                }
                "i" | "I" | "a" | "A" | "o" | "O" | "R" | "cc" | "cw" | "C" | "c$" => {
                    self.history_mark = b.history_mark();
                    if key == "R" {
                        self.replace = true;
                    }
                    self.repeat_selection = None;
                    self.repeat = key.into();
                    self.typed.clear();
                    self.after_caret = 0;
                    self.leave_visual(b);
                    self.insert = Some(Insertion::new(b, b.head));
                    return;
                }
                "p" | "P" => {
                    if reg.text.is_empty() {
                        return;
                    }
                    self.history_mark = b.history_mark();
                    let at = b.head;
                    let text = if reg.kind == Kind::Block && b.line_ending() == "\r\n" {
                        reg.text.replace('\n', "\r\n")
                    } else {
                        reg.text.clone()
                    };
                    // `Buffer::edit` materializes the virtual line with one line ending.
                    b.edit(at..at, &text);
                    let pasted_start = b.head - text.len();
                    match reg.kind {
                        Kind::Line => b.goto(first(b, b.row(pasted_start)), false),
                        Kind::Char => b.goto(b.previous(), false),
                        Kind::Block => b.goto(pasted_start, false),
                    }
                    self.repeat_selection = None;
                    self.repeat = key.into();
                    self.typed.clear();
                    self.after_caret = 0;
                    b.goto(b.head.min(last(b, b.row(b.head))), false);
                    return;
                }
                "gg" | "G" => {
                    if let Some(at) = target(b, key, page) {
                        b.goto(at, false);
                        b.goto(b.head.min(last(b, b.row(b.head))), false);
                    }
                    return;
                }
                _ => {
                    if let Some(delta) = motion::vertical_delta(key, page) {
                        if delta < 0 {
                            let at = b.vertical(delta);
                            b.goto_vertical(at.min(last(b, b.row(at))), false);
                        }
                        return;
                    }
                    // Empty virtual line has no line-local text to delete, yank, or move across.
                    return;
                }
            }
        }
        let row = b.row(b.head);
        let line = b.line(row);
        let mut insert = false;
        self.history_mark = b.history_mark();
        let mut changed = true;
        match key {
            "v" | "V" | "ctrl-v" => {
                let kind = match key {
                    "V" => Kind::Line,
                    "ctrl-v" => Kind::Block,
                    _ => Kind::Char,
                };
                if self.visual.is_some_and(|s| s.kind == kind) {
                    self.leave_visual(b);
                } else {
                    self.visual = Some(Selection {
                        anchor: self.visual.map_or(b.head, |s| s.anchor),
                        kind,
                    });
                }
                return;
            }
            "gv" => {
                if let Some((mut sel, head)) = self.saved {
                    sel.anchor = clamp_gv(b, sel.anchor);
                    self.visual = Some(sel);
                    b.goto(clamp_gv(b, head), false);
                }
                return;
            }
            ":" => {
                self.command = Some(String::new());
                return;
            }
            _ if self.visual.is_some()
                && matches!(key, "x" | "d" | "y" | "c" | "u" | "U" | ">" | "<") =>
            {
                self.apply_visual(b, key, reg, live);
                return;
            }
            "g" | "d" | "c" | "y" | "r" => {
                self.pending = key.into();
                return;
            }
            "u" | "ctrl-r" => {
                b.history(key == "ctrl-r");
                b.goto(b.head.min(last(b, b.row(b.head))), false);
                return;
            }
            "i" | "I" | "a" | "A" | "o" | "O" | "R" => {
                let cell = live.filter(|l| l.cell.is_some()).map(|l| l.range.clone());
                let limit = cell.as_ref().map_or(line.end, |r| r.end);
                match key {
                    "I" => b.goto(
                        cell.as_ref().map_or_else(|| first(b, row), |r| r.start),
                        false,
                    ),
                    "a" => b.goto(
                        cell.as_ref().map_or_else(
                            || b.next().min(limit),
                            |r| table::Cell::step(b, r, b.head, false),
                        ),
                        false,
                    ),
                    "A" => b.goto(limit, false),
                    "o" => b.edit(line.end..line.end, b.line_ending()),
                    "O" => {
                        b.edit(line.start..line.start, b.line_ending());
                        b.goto(line.start, false);
                    }
                    "R" => self.replace = true,
                    _ => {}
                }
                insert = true;
            }
            "dd" | "yy" | "cc" | "dw" | "yw" | "cw" | "d$" | "y$" | "c$" | "D" | "Y" | "C"
            | "x" => {
                let whole = matches!(key, "dd" | "yy" | "cc");
                let yank = matches!(key, "yy" | "yw" | "Y" | "y$");
                insert = matches!(key, "cc" | "cw" | "C" | "c$");
                let mut range = match key {
                    "x" => b.head..b.next().min(line.end),
                    "dw" | "yw" | "cw" => {
                        let mut end = target(b, "w", page).unwrap().min(line.end);
                        if key == "cw" && !b.text[b.head..end].trim().is_empty() {
                            end = b.head + b.text[b.head..end].trim_end().len();
                        }
                        b.head..end
                    }
                    _ if whole => line.clone(),
                    _ => b.head..line.end,
                };
                reg.text = b.text[range.clone()].to_owned();
                reg.crlf = whole && b.line_ending() == "\r\n";
                reg.kind = if whole { Kind::Line } else { Kind::Char };
                if yank {
                    return;
                }
                if key == "dd" {
                    if let Some(&start) = b.lines.get(row + 1) {
                        range.end = start;
                    } else if row > 0 {
                        range.start = b.line(row - 1).end;
                    }
                }
                b.edit(range, "");
                if key == "dd" {
                    b.goto(first(b, b.row(b.head)), false);
                }
            }
            "p" | "P" => paste(b, reg, key == "p"),
            "J" if row + 1 < b.lines.len() => {
                if live.is_some_and(|l| {
                    l.code.as_ref().is_some_and(|c| {
                        c.last && c.closing.is_none() && row >= b.row(l.current_range(b).end)
                    })
                }) {
                    changed = false;
                } else {
                    let end = first(b, row + 1);
                    let space =
                        if line.is_empty() || b.text[line.clone()].ends_with(char::is_whitespace) {
                            ""
                        } else {
                            " "
                        };
                    b.edit(line.end..end, space);
                    b.goto(line.end, false);
                }
            }
            "~" if b.head < line.end => {
                let s = &b.text[b.head..b.next()];
                let value = if s.starts_with(char::is_uppercase) {
                    s.to_lowercase()
                } else {
                    s.to_uppercase()
                };
                b.edit(b.head..b.next(), &value);
            }
            _ if key.starts_with('r') && key.chars().count() == 2 && b.head < line.end => {
                let at = b.head;
                b.edit(at..b.next(), &key[1..]);
                b.goto(at, false);
            }
            _ => {
                if let Some(delta) = motion::vertical_delta(key, page) {
                    let at = b.vertical(delta);
                    b.goto_vertical(at.min(last(b, b.row(at))), false);
                    return;
                }
                if let Some(at) = target(b, key, page) {
                    b.goto(at, false);
                }
                changed = false;
            }
        }
        if changed {
            self.repeat_selection = None;
            self.repeat = key.into();
            self.typed.clear();
            self.after_caret = 0;
            self.leave_visual(b);
        }
        if insert {
            self.insert = Some(Insertion::new(b, b.head));
        } else {
            b.goto(b.head.min(last(b, b.row(b.head))), false);
        }
    }
}

fn valid(b: &Buffer, at: usize) -> usize {
    b.text.floor_char_boundary(at.min(b.text.len()))
}

fn clamp_gv(b: &Buffer, at: usize) -> usize {
    let at = valid(b, at);
    at.min(b.line(b.row(at)).end)
}

pub(super) fn overwrite(b: &Buffer, text: &str, replace: bool) -> Range<usize> {
    let mut range = b.selection();
    if replace && range.is_empty() {
        let end = b.line(b.row(b.head)).end;
        for _ in text.graphemes(true) {
            if range.end >= end {
                break;
            }
            range.end = next(&b.text, range.end);
        }
    }
    range
}

fn paste(b: &mut Buffer, reg: &Register, after: bool) {
    let row = b.row(b.head);
    let line = b.line(row);
    let at = if after {
        b.next().min(line.end)
    } else {
        b.head
    };
    match reg.kind {
        Kind::Line => {
            let nl = if b.lines.len() == 1 && reg.crlf {
                "\r\n"
            } else {
                b.line_ending()
            };
            if after {
                b.edit(line.end..line.end, &format!("{nl}{}", reg.text));
            } else {
                b.edit(line.start..line.start, &format!("{}{nl}", reg.text));
            }
            b.goto(first(b, row + usize::from(after)), false);
        }
        Kind::Char => {
            if !reg.text.is_empty() {
                b.edit(at..at, &reg.text);
                b.goto(b.previous(), false);
            }
        }
        Kind::Block => visual::insert_block(b, at, &reg.text),
    }
}

fn stroke(k: &Keystroke) -> String {
    let key = k.key.as_str();
    if k.modifiers.control {
        return format!("ctrl-{key}");
    }
    if matches!(key, "enter" | "escape" | "backspace" | "tab") {
        return key.into();
    }
    if key == "space" {
        return " ".into();
    }
    if let Some(ch) = &k.key_char
        && !ch.is_empty()
        && (!k.modifiers.shift || ch != key)
    {
        return ch.clone();
    }
    if k.modifiers.shift {
        return match key {
            "4" => "$",
            "5" => "%",
            "6" => "^",
            ";" => ":",
            "[" => "{",
            "]" => "}",
            "`" => "~",
            "," => "<",
            "." => ">",
            _ => return key.to_uppercase(),
        }
        .into();
    }
    key.into()
}

impl Viewer {
    pub(super) fn vim_state(&self) -> Option<&State> {
        self.tabs.active()?.editor.as_ref().map(|ed| &ed.vim)
    }
    pub(super) fn vim_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.vim_enabled() {
            return false;
        }
        let pressed = k.unparse();
        if self.vim_normal() && !k.modifiers.alt && (k.modifiers.control || k.modifiers.platform) {
            let command = self.vim_state().is_some_and(|v| v.command.is_some());
            if matches!(
                k.key.as_str(),
                "i" | "x" | "z" | "y" | "backspace" | "delete"
            ) || (k.key == "k"
                && pressed != self.prefs.stroke("ctrl-j")
                && pressed != self.prefs.stroke("ctrl-k"))
                || (k.modifiers.platform && matches!(k.key.as_str(), "b" | "v"))
                || command
                    && matches!(
                        k.key.as_str(),
                        "a" | "b" | "v" | "k" | "left" | "right" | "home" | "end" | "r"
                    )
            {
                return true;
            }
        }
        let mut key = if self.vim_normal() && pressed == self.prefs.stroke("ctrl-j") {
            "ctrl-f".into()
        } else if self.vim_normal() && pressed == self.prefs.stroke("ctrl-k") {
            "ctrl-b".into()
        } else if k.modifiers.platform || k.modifiers.alt {
            return false;
        } else {
            stroke(k)
        };
        let esc = matches!(key.as_str(), "escape" | "ctrl-[");
        if !esc
            && (!self.vim_normal()
                || k.modifiers.control
                    && !matches!(
                        key.as_str(),
                        "ctrl-v" | "ctrl-u" | "ctrl-d" | "ctrl-b" | "ctrl-f" | "ctrl-r"
                    ))
        {
            return false;
        }
        if esc {
            let handled = self
                .tabs
                .active_mut()
                .and_then(|t| t.editor.as_mut())
                .is_some_and(|ed| ed.vim.escape(&mut ed.buffer, ed.live.as_ref()));
            if handled {
                self.reveal_caret();
            }
            return handled;
        }
        self.begin_typing(cx);
        let Some(ed) = self
            .tabs
            .active_mut()
            .and_then(|t| t.editor.as_mut())
            .filter(|e| e.source || e.live.is_some())
        else {
            return true;
        };
        if let Some(cmd) = &mut ed.vim.command {
            match key.as_str() {
                "enter" => {
                    let cmd = ed.vim.command.take().unwrap();
                    if matches!(cmd.as_str(), "w" | "q") {
                        ed.vim.leave_visual(&ed.buffer);
                    }
                    let yank = cmd == "y" && ed.vim.visual();
                    match cmd.as_str() {
                        "w" => self.save(false, window, cx),
                        "q" => self.close_tab(self.tabs.active_index(), cx),
                        _ => {
                            if !ed.vim.ex(
                                &mut ed.buffer,
                                &cmd,
                                &mut self.vim_register,
                                ed.live.as_ref(),
                            ) {
                                self.tabs.active_mut().unwrap().warning =
                                    Some(format!("Unknown Vim command: {cmd}").into());
                            }
                        }
                    }
                    if yank {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.vim_register.text.clone(),
                        ));
                    }
                    self.reveal_caret();
                }
                "backspace" => {
                    if cmd.pop().is_none() {
                        ed.vim.command = None;
                    }
                }
                _ if key.chars().count() == 1 => cmd.push_str(&key),
                _ => {}
            }
            return true;
        }
        if ed.vim.pending.is_empty()
            && key.len() == 1
            && let Ok(digit) = key.parse::<usize>()
            && (digit != 0 || ed.vim.count != 0)
        {
            ed.vim.count = ed.vim.count.saturating_mul(10).saturating_add(digit);
            return true;
        }
        if !ed.vim.pending.is_empty() {
            let prefix = std::mem::take(&mut ed.vim.pending);
            if key.chars().count() != 1 {
                return true;
            }
            key = prefix + &key;
        }
        if ed.vim.count > 0 && matches!(key.as_str(), "j" | "k" | "G" | "gg") {
            let count = std::mem::take(&mut ed.vim.count);
            if matches!(key.as_str(), "j" | "k")
                && let Some(live) = ed.live.as_mut()
                && live.cell.is_some()
            {
                live.grid = None;
                // Explicit cell breaks can outnumber Markdown lines.
                // Stop at the document boundary even for saturated counts.
                let steps = count.min(ed.buffer.text.len() + 1);
                let mut previous = (ed.buffer.head, ed.buffer.virtual_line.is_some());
                let arrow = if key == "j" { "down" } else { "up" };
                for _ in 0..steps {
                    self.editor_key(arrow, Default::default(), window, cx);
                    let Some(ed) = self.tabs.active().and_then(|t| t.editor.as_ref()) else {
                        break;
                    };
                    let position = (ed.buffer.head, ed.buffer.virtual_line.is_some());
                    if position == previous {
                        break;
                    }
                    previous = position;
                }
                if let Some(ed) = self.tabs.active_mut().and_then(|t| t.editor.as_mut())
                    && ed.buffer.virtual_line.is_none()
                {
                    let b = &mut ed.buffer;
                    let limit = ed
                        .live
                        .as_ref()
                        .filter(|l| l.cell.is_some())
                        .map_or_else(|| last(b, b.row(b.head)), |l| cell_last(b, l.range.clone()));
                    b.goto(b.head.min(limit), false);
                }
                return true;
            }
            let b = &mut ed.buffer;
            let delta = count.min(b.lines.len()) as isize;
            let at = match key.as_str() {
                "j" => b.vertical(delta),
                "k" => b.vertical(-delta),
                _ => first(b, (count - 1).min(b.lines.len() - 1)),
            };
            let at = at.min(last(b, b.row(at)));
            if matches!(key.as_str(), "j" | "k") {
                b.goto_vertical(at, false);
            } else {
                b.goto(at, false);
            }
            self.reveal_caret();
            return true;
        }
        if key != "g" {
            ed.vim.count = 0;
        }
        if let Some(live) = ed.live.as_mut() {
            live.grid = None;
            if matches!(key.as_str(), "j" | "k" | "h" | "l") {
                let b = &ed.buffer;
                if b.virtual_line.is_some() && matches!(key.as_str(), "h" | "l") {
                    return true;
                }
                let line = if live.cell.is_some() {
                    live.range.clone()
                } else {
                    b.line(b.row(b.head))
                };
                let next = if live.cell.is_some() {
                    table::Cell::step(b, &line, b.head, false)
                } else {
                    b.next()
                };
                if key == "h" && b.head <= line.start || key == "l" && next >= line.end {
                    return true;
                }
                let arrow = match key.as_str() {
                    "j" => "down",
                    "k" => "up",
                    "h" => "left",
                    _ => "right",
                };
                self.editor_key(arrow, Default::default(), window, cx);
                if matches!(key.as_str(), "j" | "k")
                    && let Some(ed) = self.tabs.active_mut().and_then(|t| t.editor.as_mut())
                    && ed.buffer.virtual_line.is_none()
                {
                    let b = &mut ed.buffer;
                    let limit = ed
                        .live
                        .as_ref()
                        .filter(|l| l.cell.is_some())
                        .map_or_else(|| last(b, b.row(b.head)), |l| cell_last(b, l.range.clone()));
                    b.goto(b.head.min(limit), false);
                }
                return true;
            }
            if matches!(key.as_str(), "w" | "W" | "b" | "B" | "e" | "E") {
                let back = matches!(key.as_str(), "b" | "B");
                if live.code.is_some() {
                    let prev_ix = live.ix;
                    let prev_head = ed.buffer.head;
                    let prev_range = live.range.clone();
                    let b = &mut ed.buffer;
                    let mut at = motion::word(&b.text, b.head, &key);
                    if let Some(edge) = live.word_edge(b, at) {
                        if back && b.text[..edge].trim().is_empty()
                            || !back && b.text[edge..].trim().is_empty()
                        {
                            return true;
                        }
                        at = motion::word(&b.text, edge, &key);
                        if at == b.text.len() || edge == 0 {
                            return true;
                        }
                    }
                    let target = at.min(last(b, b.row(at)));
                    b.goto(target, false);
                    self.reveal_caret();
                    // Resolve the destination in the newly activated row. A
                    // source word may be a hidden fence or a Markdown prefix.
                    if let Some(ed) = self.editor()
                        && let Some(live) = &ed.live
                        && (live.code.is_none() || !live.range.contains(&target))
                    {
                        let b = &mut ed.buffer;
                        if live.code.is_some()
                            && live.ix == prev_ix
                            && (back && target < prev_range.start
                                || !back && target >= prev_range.end)
                        {
                            b.goto(prev_head, false);
                            return true;
                        }
                        let display = live.word_display(b);
                        let text = &display.text;
                        let offset = if back {
                            motion::word(text, text.len(), &key)
                        } else {
                            let prefix = if live.code.is_none() && live.cell.is_none() {
                                live::rendered_prefix(&b.text[live.range.clone()])
                            } else {
                                0
                            };
                            let start = display.display(prefix);
                            let body = &text[start..];
                            start
                                + if matches!(key.as_str(), "e" | "E") {
                                    motion::first_word_end(body, &key)
                                } else {
                                    body.len() - body.trim_start().len()
                                }
                        };
                        let dest = live.range.start + display.source(offset);
                        b.goto(dest.min(last(b, b.row(dest))), false);
                    }
                    return true;
                }
                let b = &mut ed.buffer;
                if b.virtual_line.is_some() && !back {
                    return true;
                }
                let range = live.range.clone();
                let display = live.word_display(b);
                let from = display.display(b.head - range.start);
                let at = motion::word(&display.text, from, &key);
                let mut target = None;
                if back && from == 0 || !back && at == display.text.len() {
                    if let Some(cell) = live.cell {
                        if let Some(next) = cell.adjacent_text(b, back) {
                            let next_raw = &b.text[next.clone()];
                            let next_display = inline::DisplayText::cell(
                                next_raw,
                                &markdown::edit_spans(next_raw),
                                None,
                            );
                            let disp_at = if back {
                                motion::word(&next_display.text, next_display.text.len(), &key)
                            } else if matches!(key.as_str(), "e" | "E") {
                                motion::first_word_end(&next_display.text, &key)
                            } else {
                                next_display.text.len() - next_display.text.trim_start().len()
                            };
                            b.goto(next.start + next_display.source(disp_at), false);
                        } else if back {
                            let edge = b.line(cell.first_line()).start;
                            if edge > 0 {
                                let dest = motion::word(&b.text, edge, &key);
                                if b.row(dest) < cell.first_line() {
                                    let clamped = dest.min(last(b, b.row(dest)));
                                    target = Some(clamped);
                                    b.goto(clamped, false);
                                }
                            }
                        } else {
                            let end_line = cell.last_line();
                            let edge = b.line(end_line).end;
                            let dest = motion::word(&b.text, edge, &key);
                            if dest < b.text.len() && b.row(dest) > end_line {
                                let clamped = dest.min(last(b, b.row(dest)));
                                target = Some(clamped);
                                b.goto(clamped, false);
                            }
                        }
                    } else {
                        let edge = if back { range.start } else { range.end };
                        let dest = motion::word(&b.text, edge, &key);
                        let clamped = dest.min(last(b, b.row(dest)));
                        target = Some(clamped);
                        b.goto(clamped, false);
                    }
                } else {
                    b.goto(range.start + display.source(at), false);
                }
                self.reveal_caret();
                // Entering a fenced code block from prose or a virtual line may
                // land on the hidden fence; resolve the first/last visible word.
                if let Some(target) = target
                    && let Some(ed) = self.editor()
                    && let Some(live) = &ed.live
                    && live.code.is_some()
                    && !live.range.contains(&target)
                {
                    let b = &mut ed.buffer;
                    let display = live.word_display(b);
                    let text = &display.text;
                    let offset = if back {
                        motion::word(text, text.len(), &key)
                    } else if matches!(key.as_str(), "e" | "E") {
                        motion::first_word_end(text, &key)
                    } else {
                        text.len() - text.trim_start().len()
                    };
                    let dest = live.range.start + display.source(offset);
                    b.goto(dest.min(last(b, b.row(dest))), false);
                    return true;
                }
                // A new row may start with a bullet or a hidden delimiter.
                if matches!(key.as_str(), "w" | "W")
                    && let Some(ed) = self.editor()
                    && let Some(live) = &ed.live
                    && live.code.is_none()
                {
                    let b = &mut ed.buffer;
                    let line = b.line(b.row(b.head));
                    let mut dest = b.head;
                    if live.cell.is_none()
                        && let Some(prefix) = commands::prefix(&b.text[line.clone()])
                    {
                        dest = dest.max(line.start + prefix.len);
                    }
                    let display = live.word_display(b);
                    let local = dest - live.range.start;
                    b.goto(
                        live.range.start + display.source(display.display(local)),
                        false,
                    );
                }
                return true;
            }
            if live.cell.is_some() && matches!(key.as_str(), "0" | "^" | "$") {
                let range = live.range.clone();
                let b = &mut ed.buffer;
                let dest = match key.as_str() {
                    "0" => range.start,
                    "^" => (range.end - b.text[range.clone()].trim_start().len())
                        .min(cell_last(b, range)),
                    _ => cell_last(b, range),
                };
                b.goto(dest, false);
                self.reveal_caret();
                return true;
            }
            let cell_repeat = key == "."
                && ed.vim.repeat_selection.is_none()
                && matches!(ed.vim.repeat.as_str(), "i" | "I" | "a" | "A")
                && !ed.vim.typed.contains(['|', '\n', '\r']);
            if live.cell.is_some()
                && !ed.vim.visual()
                && !cell_repeat
                && !matches!(
                    key.as_str(),
                    "i" | "I"
                        | "a"
                        | "A"
                        | "v"
                        | "V"
                        | "ctrl-v"
                        | "gv"
                        | "g"
                        | "gg"
                        | "G"
                        | "%"
                        | "{"
                        | "}"
                        | "d"
                        | "c"
                        | "y"
                        | "r"
                        | "ctrl-d"
                        | "ctrl-u"
                        | "ctrl-f"
                        | "ctrl-b"
                        | "u"
                        | "ctrl-r"
                        | ":"
                )
            {
                self.toggle(cx);
            }
        }
        let line_height = self
            .tabs
            .active()
            .and_then(|t| t.editor.as_ref())
            .map_or(24. * self.zoom_factor(), |ed| ed.line_height());
        let page = ((f32::from(window.viewport_size().height) / line_height) as isize - 2).max(2);
        let ed = self.tabs.active_mut().unwrap().editor.as_mut().unwrap();
        let yank = matches!(key.as_str(), "yy" | "Y" | "yw" | "y$")
            || key == "y" && ed.vim.visual.is_some();
        ed.vim.run(
            &mut ed.buffer,
            &key,
            page,
            &mut self.vim_register,
            ed.live.as_ref(),
        );
        if yank {
            cx.write_to_clipboard(ClipboardItem::new_string(self.vim_register.text.clone()));
        }
        self.reveal_caret();
        true
    }
}

pub(super) const PREVIEW_GUTTER: f32 = 32.;

pub(super) fn gutter_label(
    row: usize,
    caret: usize,
    theme: Theme,
    font: gpui::Font,
) -> (String, gpui::TextRun) {
    let label = number(row, caret).to_string();
    let run = gpui::TextRun {
        len: label.len(),
        font,
        color: if row == caret {
            theme.accent
        } else {
            theme.muted
        },
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    (label, run)
}

// Nested items have independent text layouts but share a single list row.
// Read the positions after paint so wrapping and the editable row agree.
pub(super) fn list_gutter(
    ix: usize,
    items: Vec<(Vec<u32>, usize)>,
    caret: usize,
    rcx: &RenderCx,
) -> impl IntoElement + use<> {
    let viewer = rcx.viewer.clone();
    let font = gpui::font(rcx.mono_font.clone());
    let theme = rcx.theme;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let Some(view) = viewer.upgrade() else { return };
            let Some(tab) = view.read(cx).tabs.active() else {
                return;
            };
            let Some(ed) = tab.editor.as_ref() else {
                return;
            };
            let mut positions = Vec::new();
            let hits = tab.hits.borrow();
            for (mut path, row) in items {
                path.push(0);
                let position = if let Some(live) = tab.live().filter(|l| l.ix == ix && !l.trailing)
                {
                    live.caret_bounds(ed.buffer.lines[row])
                        .map(|r| (r.top(), r.size.height))
                } else {
                    hits.iter()
                        .find(|h| h.key.0 == path)
                        .map(|h| (h.layout.bounds().top(), h.layout.line_height()))
                };
                let Some((y, height)) = position else {
                    continue;
                };
                positions.push((row, y, height));
            }
            drop(hits);
            for (row, y, height) in positions {
                let (label, run) = gutter_label(row, caret, theme, font.clone());
                let line = window.text_system().shape_line(
                    label.into(),
                    window.rem_size() * 0.875,
                    &[run],
                    None,
                );
                let _ = line.paint(
                    point(bounds.right() - window.rem_size() * 0.5 - line.width, y),
                    height,
                    window,
                    cx,
                );
            }
        },
    )
    .absolute()
    .left_0()
    .top_0()
    .w(px(52.))
    .h_full()
}

pub(super) fn number(row: usize, caret: usize) -> usize {
    if row == caret {
        row + 1
    } else {
        row.abs_diff(caret)
    }
}

fn cell_last(b: &Buffer, range: Range<usize>) -> usize {
    table::Cell::step(b, &range, range.end, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(text: &str, keys: &str) -> (String, usize) {
        let mut b = Buffer::new(text.into());
        let mut state = State::default();
        let mut reg = Register::default();
        for key in keys.split_whitespace() {
            if key == "esc" {
                state.escape(&mut b, None);
            } else if state.insert.is_some() {
                let range = overwrite(&b, key, state.replace);
                b.edit(range, key);
            } else if let Some(cmd) = key.strip_prefix(':') {
                assert!(state.ex(&mut b, cmd, &mut reg, None));
            } else {
                state.run(&mut b, key, 4, &mut reg, None);
            }
        }
        (b.text, b.head)
    }

    #[test]
    fn changes_repeat_and_preserve_line_endings() {
        for (text, keys, want) in [
            ("one two", "cw hi esc w .", "hi hi"),
            ("one two", "cw h i esc u", "one two"),
            ("abc", "R x y esc u ctrl-r", "xyc"),
            ("a\r\nb", "yy p", "a\r\na\r\nb"),
            ("a\r\nb", "G dd P", "b\r\na"),
            ("a\r\nb", "o hi esc", "a\r\nhi\r\nb"),
            ("a\n  b", "J", "a b"),
            ("a🇨🇴b", "l ré ~", "aÉb"),
            ("a🇨🇴b", "l x .", "a"),
            ("abc", "l Y 0 P", "bcabc"),
            ("abc", "l D", "a"),
            ("abc", "l C hi esc", "ahi"),
            ("abc\nx", "cc y esc", "y\nx"),
            ("one two", "yw P", "one one two"),
            ("ab\ncd", "R xyz esc", "xyz\ncd"),
            ("ab", "i x esc l .", "xxab"),
        ] {
            assert_eq!(edit(text, keys).0, want, "{keys}");
        }
    }

    #[test]
    fn visual_ranges_and_commands() {
        for (text, keys, want) in [
            ("héllo", "l v l y $ p", "hélloél"),
            ("abc", "$ v h d", "a"),
            ("abcdef", "v l d .", "ef"),
            ("abc\ndef", "V j > gv <", "abc\ndef"),
            ("abc\ndef", "ctrl-v j c Q esc", "Qbc\nQef"),
            ("abc\ndef", "ctrl-v j y P", "aabc\nddef"),
            ("z\na\nb", "V j :sort", "a\nz\nb"),
            ("c\na\nb", ":sort", "a\nb\nc"),
            ("z\na\nb\n", ":sort", "a\nb\nz\n"),
            ("z\r\na\r\nb\r\n", ":sort", "a\r\nb\r\nz\r\n"),
            ("z\na\n\n", ":sort", "\na\nz\n"),
            ("z\na\n", "V G :sort", "a\nz\n"),
            ("foo\nfoo", "V j :s/o/x/g", "fxx\nfxx"),
            ("abc\ndef", "V d", "def"),
            ("ÁBC", "v $ u", "ábc"),
            ("a\nb", "G V c q esc", "a\nq"),
        ] {
            assert_eq!(edit(text, keys).0, want, "{keys}");
        }
        assert_eq!(edit("a\n  b\nc", ":2").1, 4);
        assert_eq!([number(1, 3), number(3, 3), number(4, 3)], [2, 4, 1]);
    }

    #[test]
    fn normal_caret_clamps_after_undo_visual_delete_and_block_change_aligns() {
        // #23: u / ctrl-r / V d at EOF / v $ d must clamp caret onto last char so x/~ works.
        assert_eq!(edit("hello\nworld", "j V d x").0, "hell");
        assert_eq!(edit("hello", "A ! esc u x").0, "hell");
        assert_eq!(edit("hello", "$ x u x").0, "hell");
        assert_eq!(edit("hello", "$ v h d ~").0, "heL");

        // #24: Visual Block `c` across a shorter intermediate line keeps start column.
        assert_eq!(
            edit("foo bar\n\nbaz qux", "w ctrl-v j j c X esc").0,
            "foo Xar\n    X\nbaz Xux"
        );
        // With the column retained, another w extends through the last word.
        assert_eq!(
            edit("foo bar\n\nbaz qux", "w ctrl-v j j w c X esc").0,
            "foo X\n    X\nbaz X"
        );

        // #25: Single-step `u` after `O`, Visual Block `c`, Backspace, and auto-pairing.
        assert_eq!(edit("abc", "O h i esc u").0, "abc");
        assert_eq!(edit("abc\ndef", "ctrl-v j c Q esc u").0, "abc\ndef");
        let mut b = Buffer::new(String::new());
        let mut state = State::default();
        let mut reg = Register::default();
        state.run(&mut b, "i", 4, &mut reg, None);
        for ch in ["h", "e", "l", "x"] {
            b.type_text(ch);
        }
        b.edit(b.previous()..b.head, "");
        for ch in ["l", "o"] {
            b.type_text(ch);
        }
        state.escape(&mut b, None);
        assert_eq!(b.text, "hello");
        state.run(&mut b, "u", 4, &mut reg, None);
        assert_eq!(b.text, "");

        let mut b = Buffer::new(String::new());
        let mut state = State::default();
        state.run(&mut b, "i", 4, &mut reg, None);
        for ch in ["(", "h", "i"] {
            b.type_text(ch);
        }
        state.escape(&mut b, None);
        assert_eq!(b.text, "(hi)");
        state.run(&mut b, "u", 4, &mut reg, None);
        assert_eq!(b.text, "");
    }

    #[test]
    fn gv_clamps_crlf_and_preserves_valid_endpoints() {
        // After deleting characters on a CRLF line, `gv` must not leave head on `\n`.
        assert_eq!(edit("abc\r\ndef", "$ v v 0 x x gv v D").0, "c\r\ndef");
        assert_eq!(edit("abc\r\ndef", "$ v v 0 x x gv v x").0, "c\r\ndef");
        // Preserves valid non-grapheme char boundaries (e.g. `^` before combining mark).
        assert_eq!(edit(" \u{0301}abc", "^ v esc gv d").0, " abc");

        // Fresh visual deletion and `gv` from line.end (e.g. after mouse click
        // past line end) must preserve the line.end endpoint and only delete `\n`.
        for keys in [["v", "d"].as_slice(), &["v", "esc", "gv", "d"]] {
            let mut b = Buffer::new("abc\ndef".into());
            b.goto(3, false);
            let mut state = State::default();
            let mut reg = Register::default();
            for key in keys {
                if *key == "esc" {
                    state.escape(&mut b, None);
                } else {
                    state.run(&mut b, key, 4, &mut reg, None);
                }
            }
            assert_eq!(b.text, "abcdef", "{keys:?}");
        }
    }

    #[test]
    fn visual_block_paste_past_eof_preserves_last_line_suffix() {
        // Multi-line block paste extending past EOF must keep trailing text on
        // the original last line instead of moving it to the last added line.
        assert_eq!(edit("1\n2\nabcde", "ctrl-v j y G p").0, "1\n2\na1bcde\n 2");
        assert_eq!(
            edit("1\n2\n3\nabcde", "ctrl-v j j y G p").0,
            "1\n2\n3\na1bcde\n 2\n 3"
        );
        assert_eq!(
            edit("1\r\n2\r\nabcde", "ctrl-v j y G p").0,
            "1\r\n2\r\na1bcde\r\n 2"
        );
        // Pasting via P on a single-line buffer with a pre-populated block register.
        let mut b = Buffer::new("ébcde".into());
        let mut state = State::default();
        let mut reg = Register {
            text: "1\n2".into(),
            kind: Kind::Block,
            crlf: false,
        };
        state.run(&mut b, "l", 4, &mut reg, None);
        state.run(&mut b, "P", 4, &mut reg, None);
        assert_eq!(b.text, "é1bcde\n 2");
    }
}
