//! Markdown keyboard commands shared by Preview and Source.
use super::buffer::Buffer;

pub(super) struct Prefix<'a> {
    pub marker: &'a str,
    pub task: Option<bool>,
    pub len: usize,
    pub indent: &'a str,
}

// Preserve the exact marker spacing, including compact nested quotes.
pub(super) fn quote_prefix(line: &str) -> &str {
    let mut rest = line;
    while let Some(body) = rest.trim_start_matches(' ').strip_prefix('>') {
        if rest.len() - body.len() > 4 {
            break;
        }
        rest = body.strip_prefix([' ', '\t']).unwrap_or(body);
    }
    &line[..line.len() - rest.len()]
}

pub(super) fn prefix(line: &str) -> Option<Prefix<'_>> {
    let body = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - body.len()];
    let (marker, rest) = body.split_once(' ')?;
    if !matches!(marker, "-" | "*" | "+") {
        let digits = marker.strip_suffix(['.', ')'])?;
        if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let task = match rest.get(..4) {
        Some("[ ] ") => Some(false),
        Some("[x] " | "[X] ") => Some(true),
        _ => None,
    };
    Some(Prefix {
        marker,
        indent,
        task,
        len: indent.len() + marker.len() + 1 + if task.is_some() { 4 } else { 0 },
    })
}

impl Buffer {
    pub fn line_ending(&self) -> &'static str {
        if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        }
    }
    pub fn code_newline(&mut self, plain: bool) {
        let sel = self.selection();
        let left = &self.text[self.lines[self.row(sel.start)]..sel.start];
        let indent = if plain {
            ""
        } else {
            &left[..left.len() - left.trim_start_matches([' ', '\t']).len()]
        };
        self.edit(sel, &format!("{}{indent}", self.line_ending()));
    }
    pub fn newline(&mut self, plain: bool) {
        let nl = self.line_ending();
        let sel = self.selection();
        let line = self.line(self.row(sel.start));
        let raw = &self.text[line.clone()];
        let quote = quote_prefix(raw);
        let body = &raw[quote.len()..];
        let content = line.start + quote.len();
        if sel.start < content {
            self.edit(sel, nl);
        } else if !plain && !quote.is_empty() && body.trim().is_empty() && sel.is_empty() {
            // Keep a separator so plain text can't become a lazy continuation.
            let parent = &quote[..quote.rfind('>').unwrap()];
            self.edit(line, &format!("{parent}{nl}{parent}"));
        } else if let Some(p) = prefix(body)
            && sel.start >= content + p.len
            && (!plain || !quote.is_empty())
        {
            if plain {
                self.edit(sel, &format!("{nl}{quote}{}", " ".repeat(p.len)));
                return;
            }
            if body[p.len..].trim().is_empty() && sel.is_empty() {
                self.edit(content..line.end, "");
                return;
            }
            let mut insert = format!("{nl}{quote}{}", p.indent);
            if let Some(digits) = p.marker.strip_suffix(['.', ')']) {
                insert.push_str(&(digits.parse::<u32>().unwrap() + 1).to_string());
                insert.push_str(&p.marker[digits.len()..]);
            } else {
                insert.push_str(p.marker)
            }
            insert.push(' ');
            if p.task.is_some() {
                insert.push_str("[ ] ");
            }
            self.edit(sel, &insert);
        } else {
            self.edit(sel, &format!("{nl}{quote}"));
        }
    }

    pub fn indent_item(&mut self, out: bool) -> bool {
        let line = self.line(self.row(self.head));
        let Some(p) = prefix(&self.text[line.clone()]) else {
            return false;
        };
        if !self.selection().is_empty() {
            return false;
        }
        let head = self.head;
        if out {
            let n = if p.indent.starts_with('\t') {
                1
            } else {
                p.indent.len().min(4)
            };
            self.edit(line.start..line.start + n, "");
            self.goto(head.saturating_sub(n).max(line.start), false);
        } else {
            self.edit(line.start..line.start, "\t");
            self.goto(head + 1, false);
        }
        true
    }

    // Pair only direct keystrokes. Paste and IME composition must keep
    // their exact bytes, even if they happen to contain one delimiter.
    pub fn type_text(&mut self, text: &str) {
        let sel = self.selection();
        let before = &self.text[..sel.start];
        let after = &self.text[sel.end..];
        if text == " "
            && sel.is_empty()
            && before.ends_with('*')
            && after.starts_with('*')
            && before[..before.len() - 1]
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.edit(sel.start..sel.start + 1, " ");
            return;
        }
        let close = match text {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "*" | "_" | "`" | "\"" => text,
            _ => "",
        };
        let skip =
            matches!(text, ")" | "]" | "}" | "*" | "_" | "`" | "\"") && after.starts_with(text);
        let double = matches!(text, "*" | "_" | "`")
            && before.ends_with(text)
            && after.starts_with(text)
            && !before
                .trim_end_matches(text)
                .ends_with(char::is_alphanumeric);
        if sel.is_empty() && skip && !double {
            self.goto(sel.start + text.len(), false);
        } else if !close.is_empty()
            && (!sel.is_empty()
                || double
                || after
                    .chars()
                    .next()
                    .is_none_or(|c| c.is_whitespace() || ")]}.,;:!?".contains(c))
                    && (!matches!(text, "*" | "_") || !before.ends_with(char::is_alphanumeric)))
        {
            let start = sel.start + text.len();
            let len = sel.len();
            let insert = format!("{text}{}{close}", &self.text[sel.clone()]);
            self.edit(sel, &insert);
            self.goto(start, false);
            self.goto(start + len, true);
        } else {
            self.edit(sel, text);
        }
    }

    pub fn paired_backspace(&self) -> bool {
        if self.head == 0 || self.head >= self.text.len() {
            return false;
        }
        matches!(
            &self.text.as_bytes()[self.head - 1..=self.head],
            b"()" | b"[]" | b"{}" | b"**" | b"__" | b"``" | b"\"\""
        )
    }

    pub fn wrap(&mut self, open: &str, close: &str) {
        let sel = self.selection();
        let start = sel.start;
        let len = sel.len();
        if len == 0 && self.text[start..].starts_with(close) && !self.text[..start].ends_with(open)
        {
            self.goto(start + close.len(), false);
            return;
        }
        if self.text[..start].ends_with(open) && self.text[sel.end..].starts_with(close) {
            let inner = self.text[sel.clone()].to_owned();
            self.edit(start - open.len()..sel.end + close.len(), &inner);
            self.goto(start - open.len(), false);
        } else {
            let insert = format!("{open}{}{close}", &self.text[sel.clone()]);
            self.edit(sel, &insert);
            self.goto(start + open.len(), false);
        }
        self.goto(self.head + len, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markdown_indentation_and_continuation() {
        for (before, after) in [
            ("3) abc", "\n4) "),
            ("> hi", "\n> "),
            ("  + [X] task", "\n  + [ ] "),
            ("a. b", "\n"),
            ("price 1.", "\n"),
        ] {
            let mut b = Buffer::new(before.into());
            b.goto(before.len(), false);
            b.newline(false);
            assert_eq!(&b.text[before.len()..], after);
        }
        let mut b = Buffer::new("- item\r\n".into());
        b.goto(6, false);
        assert!(b.indent_item(false));
        assert_eq!((&*b.text, b.head), ("\t- item\r\n", 7));
        assert!(b.indent_item(true));
        b.newline(true);
        assert_eq!(b.text, "- item\r\n\r\n");
    }

    #[test]
    fn quote_continuation_matches_live_preview() {
        for (before, plain, expected) in [
            ("   > hi", false, "   > hi\n   > "),
            ("    > hi", false, "    > hi\n"),
            ("> hi", true, "> hi\n> "),
            (">no", false, ">no\n>"),
            ("> ", false, "\n"),
            ("> ", true, "> \n> "),
            ("> > nest", false, "> > nest\n> > "),
            ("> > ", false, "> \n> "),
            (">> ", false, ">\n>"),
            ("> 1. item", false, "> 1. item\n> 2. "),
            ("> - [x] done", false, "> - [x] done\n> - [ ] "),
            ("> - item", true, "> - item\n>   "),
            ("> - ", false, "> "),
            ("> foo\r\n> ", false, "> foo\r\n\r\n"),
        ] {
            let mut b = Buffer::new(before.into());
            b.goto(before.len(), false);
            b.newline(plain);
            assert_eq!(b.text, expected, "{before:?}");
            b.history(false);
            assert_eq!(b.text, before);
        }
    }
}
