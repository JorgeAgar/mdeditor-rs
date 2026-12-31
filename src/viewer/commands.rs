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
    let after_bom = line.strip_prefix('\u{feff}').unwrap_or(line);
    let mut rest = after_bom;
    while let Some(body) = rest.trim_start_matches(' ').strip_prefix('>') {
        if rest.len() - body.len() > 4 {
            break;
        }
        rest = body.strip_prefix([' ', '\t']).unwrap_or(body);
    }
    if rest.len() == after_bom.len() {
        ""
    } else {
        &line[..line.len() - rest.len()]
    }
}

pub(super) fn prefix(line: &str) -> Option<Prefix<'_>> {
    let after_bom = line.strip_prefix('\u{feff}').unwrap_or(line);
    let bom = line.len() - after_bom.len();
    let body = after_bom.trim_start_matches([' ', '\t']);
    let indent = &after_bom[..after_bom.len() - body.len()];
    let (marker, rest) = body.split_once([' ', '\t'])?;
    if !matches!(marker, "-" | "*" | "+") {
        let digits = marker.strip_suffix(['.', ')'])?;
        if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let task = match rest.get(..4) {
        Some("[ ] " | "[ ]\t") => Some(false),
        Some("[x] " | "[X] " | "[x]\t" | "[X]\t") => Some(true),
        _ => None,
    };
    Some(Prefix {
        marker,
        indent,
        task,
        len: bom + indent.len() + marker.len() + 1 + if task.is_some() { 4 } else { 0 },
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
    pub fn code_newline(&mut self, plain: bool, depth: usize) {
        let sel = self.selection();
        let left = &self.text[self.lines[self.row(sel.start)]..sel.start];
        let mut body = left;
        for _ in 0..depth {
            let Some((_, rest)) = body.split_once('>') else {
                break;
            };
            body = rest.strip_prefix([' ', '\t']).unwrap_or(rest);
        }
        if !plain {
            body = body.trim_start_matches([' ', '\t']);
        }
        let indent = left[..left.len() - body.len()].trim_start_matches('\u{feff}');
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
        let next_quote = quote.strip_prefix('\u{feff}').unwrap_or(quote);
        if sel.start < content {
            self.edit(sel, nl);
        } else if !plain && !quote.is_empty() && body.trim().is_empty() && sel.is_empty() {
            // Keep a separator so plain text can't become a lazy continuation.
            let parent = &quote[..quote.rfind('>').unwrap()];
            let next_parent = parent.strip_prefix('\u{feff}').unwrap_or(parent);
            self.edit(line, &format!("{parent}{nl}{next_parent}"));
        } else if let Some(p) = prefix(body)
            && sel.start >= content + p.len
            && (!plain || !quote.is_empty())
        {
            if plain {
                self.edit(sel, &format!("{nl}{next_quote}{}", " ".repeat(p.len)));
                return;
            }
            if body[p.len..].trim().is_empty() && sel.is_empty() {
                let row = self.row(sel.start);
                let after_content = row > 0 && {
                    let prev = &self.text[self.line(row - 1)];
                    !prev[quote_prefix(prev).len()..].trim().is_empty()
                };
                // Keep a blank separator after a populated line so following
                // prose cannot become a lazy continuation of the previous item.
                let replacement = if after_content {
                    format!("{nl}{next_quote}")
                } else {
                    String::new()
                };
                self.edit(content..line.end, &replacement);
                return;
            }
            let mut insert = format!("{nl}{next_quote}{}", p.indent);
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
            self.edit(sel, &format!("{nl}{next_quote}"));
        }
    }

    pub fn indent_item(&mut self, out: bool) -> bool {
        let line = self.line(self.row(self.head));
        let raw = &self.text[line.clone()];
        let bom = raw.len() - raw.strip_prefix('\u{feff}').unwrap_or(raw).len();
        let offset = quote_prefix(raw).len().max(bom);
        let Some(p) = prefix(&raw[offset..]) else {
            return false;
        };
        if !self.selection().is_empty() {
            return false;
        }
        let head = self.head;
        let at = line.start + offset;
        if out {
            let n = if p.indent.starts_with('\t') {
                1
            } else {
                let quote = quote_prefix(raw).trim_start_matches('\u{feff}');
                let quote_bare = quote.trim_end();
                let mut parent = None;
                for previous in self.text[..line.start].lines().rev() {
                    let previous = previous.trim_start_matches('\u{feff}');
                    if previous.trim().is_empty() {
                        if quote.is_empty() {
                            continue;
                        }
                        break;
                    }
                    let body = if quote.is_empty() {
                        previous
                    } else if let Some(rest) = previous.strip_prefix(quote) {
                        rest
                    } else if previous.trim_end() == quote_bare {
                        continue;
                    } else {
                        break;
                    };
                    if body.trim().is_empty() {
                        continue;
                    }
                    if let Some(prev) = prefix(body) {
                        if prev.indent.len() < p.indent.len() {
                            parent = Some(prev.indent.len());
                            break;
                        }
                    } else if !body.starts_with([' ', '\t']) {
                        break;
                    }
                }
                parent.map_or(p.indent.len().min(4), |width| p.indent.len() - width)
            };
            self.edit(at..at + n, "");
            self.goto(
                if head < at {
                    head
                } else {
                    head.saturating_sub(n).max(at)
                },
                false,
            );
        } else {
            let indent = if offset > bom { "    " } else { "\t" };
            self.edit(at..at, indent);
            self.goto(if head < at { head } else { head + indent.len() }, false);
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
            && before.bytes().rev().take_while(|&b| b == b'*').count() == 1
            && should_double(before, after, b'*')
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
        let double =
            matches!(text, "*" | "_" | "`") && should_double(before, after, text.as_bytes()[0]);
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
        let selected = &self.text[sel.clone()];
        let emphasis = !sel.is_empty() && matches!(open, "*" | "**");
        let multiline = emphasis && selected.contains('\n');
        if emphasis && !multiline {
            if selected.trim().is_empty() {
                return;
            }
            let start = sel.end - selected.trim_start().len();
            let end = sel.start + selected.trim_end().len();
            self.goto(start, false);
            self.goto(end, true);
        }
        let sel = self.selection();
        let start = sel.start;
        let len = sel.len();
        let single_star = open == "*" && close == "*";
        let left_stars = self.text[..start]
            .bytes()
            .rev()
            .take_while(|&b| b == b'*')
            .count();
        let right_stars = self.text[sel.end..]
            .bytes()
            .take_while(|&b| b == b'*')
            .count();
        let can_skip = if single_star {
            right_stars % 2 == 1 && left_stars % 2 == 0
        } else {
            self.text[start..].starts_with(close) && !self.text[..start].ends_with(open)
        };
        if len == 0 && can_skip {
            self.goto(start + close.len(), false);
            return;
        }
        let wrapped = if single_star {
            left_stars % 2 == 1 && right_stars % 2 == 1
        } else {
            self.text[..start].ends_with(open) && self.text[sel.end..].starts_with(close)
        };
        if wrapped {
            let inner = self.text[sel.clone()].to_owned();
            self.edit(start - open.len()..sel.end + close.len(), &inner);
            self.goto(start - open.len(), false);
        } else if multiline {
            // Existing delimiters around the whole selection take precedence.
            let selected = &self.text[sel.clone()];
            let mut result = String::new();
            for line in selected.split_inclusive('\n') {
                let content = line.trim();
                if content.is_empty() {
                    result.push_str(line);
                    continue;
                }
                let start = line.len() - line.trim_start().len();
                result.push_str(&line[..start]);
                result.push_str(&super::table::grid::toggle_cell_marker(content, open));
                result.push_str(&line[start + content.len()..]);
            }
            self.edit(sel.clone(), &result);
            self.goto(sel.start, false);
            self.goto(sel.start + result.len(), true);
            return;
        } else if emphasis {
            let toggled = super::table::grid::toggle_cell_marker(&self.text[sel.clone()], open);
            if toggled.len() < len {
                self.edit(sel, &toggled);
                self.goto(start, false);
                self.goto(start + toggled.len(), true);
                return;
            }
            self.edit(sel, &toggled);
            self.goto(self.head - close.len() - len, false);
        } else {
            let insert = format!("{open}{}{close}", &self.text[sel.clone()]);
            self.edit(sel, &insert);
            // The first edit below a block also inserts the line ending.
            self.goto(self.head - close.len() - len, false);
        }
        self.goto(self.head + len, true);
    }
}

// Upgrade an empty auto-paired delimiter (`*|*` -> `**|**`, `` `|` `` -> `` ``|`` ``)
// without mistaking a closing delimiter after punctuation or trailing spaces for a new opener.
fn should_double(before: &str, after: &str, ch: u8) -> bool {
    let before_run = before.bytes().rev().take_while(|&b| b == ch).count();
    let after_run = after.bytes().take_while(|&b| b == ch).count();
    if before_run == 0 || before_run >= 3 || before_run != after_run {
        return false;
    }
    let prefix = &before[..before.len() - before_run];
    let line_prefix = prefix.rsplit('\n').next().unwrap_or("");
    let open_pos = line_prefix
        .chars()
        .next_back()
        .is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '>' | '"' | '\''));
    if !open_pos {
        return false;
    }
    let bytes = line_prefix.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != ch {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == ch {
            i += 1;
        }
        let run = i - start;
        if ch != b'`' {
            let left_ws = line_prefix[..start]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
            let right_ws = line_prefix[i..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace);
            // A standalone `*` bullet or operator surrounded by spaces does not open emphasis.
            if left_ws && right_ws {
                continue;
            }
            if stack.last() == Some(&run) && !left_ws {
                stack.pop();
            } else if !right_ws {
                stack.push(run);
            }
        } else if stack.last() == Some(&run) {
            stack.pop();
        } else {
            stack.push(run);
        }
    }
    stack.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiline_code_selection_keeps_one_pair_of_delimiters() {
        let mut b = Buffer::new("first\nsecond".into());
        b.goto(0, false);
        b.goto(b.text.len(), true);
        b.wrap("`", "`");
        assert_eq!(b.text, "`first\nsecond`");
        assert_eq!(b.selection(), 1..13);
    }

    #[test]
    fn unwrap_existing_multiline_emphasis() {
        for marker in ["*", "**"] {
            let text = "first\r\nsecond";
            let mut b = Buffer::new(format!("{marker}{text}{marker}"));
            b.goto(marker.len(), false);
            b.goto(marker.len() + text.len(), true);
            b.wrap(marker, marker);
            assert_eq!(b.text, text);
            assert_eq!(b.selection(), 0..text.len());
            b.history(false);
            assert_eq!(b.text, format!("{marker}{text}{marker}"));
        }
    }

    #[test]
    fn selection_emphasis_preserves_whitespace_and_paragraphs() {
        let mut b = Buffer::new("前 one\n\ntwo end".into());
        b.goto(3, false);
        b.goto(12, true);
        b.wrap("**", "**");
        assert_eq!(b.text, "前 **one**\n\n**two** end");
        assert_eq!(&b.text[b.selection()], " **one**\n\n**two**");
        b.history(false);
        assert_eq!(b.text, "前 one\n\ntwo end");
        for marker in ["*", "**"] {
            for (input, expected) in [
                ("word next", "MwordM next"),
                ("  café \r\n\r\n text ", "  McaféM \r\n\r\n MtextM "),
                (" \t ", " \t "),
            ] {
                let mut b = Buffer::new(input.into());
                b.goto(if input == "word next" { 5 } else { input.len() }, true);
                b.wrap(marker, marker);
                assert_eq!(b.text, expected.replace('M', marker));
                b.wrap(marker, marker);
                assert_eq!(b.text, input);
            }
        }
    }

    #[test]
    fn outdent_one_list_level() {
        for (before, after) in [
            ("- A\n  - B\n    - C\n    - D", "- A\n  - B\n    - C\n  - D"),
            (
                "- Top\n  - Child\n    - Grandchild",
                "- Top\n  - Child\n  - Grandchild",
            ),
            (
                "> - Top\n>   - Child\n>     - G",
                "> - Top\n>   - Child\n>   - G",
            ),
            (
                "- Top\n\n  - Child\n\n    - Grandchild",
                "- Top\n\n  - Child\n\n  - Grandchild",
            ),
            (
                "- Top\n  - Child\n\n    continuation\n\n    - Grandchild",
                "- Top\n  - Child\n\n    continuation\n\n  - Grandchild",
            ),
            (
                "> - Top\n>\n>   - Child\n>\n>     - Grandchild",
                "> - Top\n>\n>   - Child\n>\n>   - Grandchild",
            ),
            (
                "- Old\n\nParagraph\n\n    - Lone",
                "- Old\n\nParagraph\n\n- Lone",
            ),
            ("- Top\n    - Child", "- Top\n- Child"),
        ] {
            let mut b = Buffer::new(before.into());
            b.goto(before.len(), false);
            assert!(b.indent_item(true));
            assert_eq!(b.text, after);
            assert_eq!(b.head, after.len());
        }
    }

    #[test]
    fn markdown_indentation_and_continuation() {
        for (before, after) in [
            ("-\tFirst", "\n- "),
            ("- [ ]\tFirst", "\n- [ ] "),
            ("1.\t[X]\tFirst", "\n2. [ ] "),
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
            ("- first\n- ", false, "- first\n\n"),
            ("- first\r\n- ", false, "- first\r\n\r\n"),
            ("- first\n\n- ", false, "- first\n\n"),
            ("> - first\n> - ", false, "> - first\n> \n> "),
            ("- ", false, ""),
            ("\u{feff}> hello", false, "\u{feff}> hello\n> "),
            ("\u{feff}> - item", false, "\u{feff}> - item\n> - "),
            ("\u{feff}> - item", true, "\u{feff}> - item\n>   "),
            ("\u{feff}> > ", false, "\u{feff}> \n> "),
            ("\u{feff}> ", false, "\u{feff}\n"),
            ("\u{feff}> - a\n> - ", false, "\u{feff}> - a\n> \n> "),
        ] {
            let mut b = Buffer::new(before.into());
            b.goto(before.len(), false);
            b.newline(plain);
            assert_eq!(b.text, expected, "{before:?}");
            b.history(false);
            assert_eq!(b.text, before);
        }
    }

    #[test]
    fn auto_pair_closes_delimiters_after_punctuation_and_spaces() {
        for input in [
            "**Note:**",
            "**Done!**",
            "**foo()**",
            "**🎉**",
            "**trailing **",
            "__end:__",
            "``a()``",
            "``a ``",
            "***both!***",
            "* bullet **bold:**",
            "2 * 3 = **6!**",
            "(**inside:**)",
            "\"**bold**\"",
            "'**bold**'",
            "\"__em__\"",
            "\"``a()``\"",
            "\"**Note:**\"",
            "**\"Note\"**",
            "**'hello'**",
        ] {
            let mut b = Buffer::new(String::new());
            for ch in input.chars() {
                let mut s = [0u8; 4];
                b.type_text(ch.encode_utf8(&mut s));
            }
            assert_eq!(b.text, input, "typed {input:?}");
            assert_eq!(b.head, input.len(), "caret after {input:?}");
        }
        // Opening triple backticks still doubles up to 3.
        let mut b = Buffer::new(String::new());
        for _ in 0..3 {
            b.type_text("`");
        }
        assert_eq!(b.text, "``````");
        assert_eq!(b.head, 3);
    }

    #[test]
    fn wrap_combines_bold_and_italic_without_stripping_bold() {
        let mut b = Buffer::new("hello".into());
        b.goto(0, false);
        b.goto(5, true);
        b.wrap("**", "**");
        assert_eq!(b.text, "**hello**");
        b.wrap("*", "*");
        assert_eq!(b.text, "***hello***");
        b.wrap("*", "*");
        assert_eq!(b.text, "**hello**");
        b.wrap("**", "**");
        assert_eq!(b.text, "hello");

        // Pressing Ctrl+I right before closing `**` must not split `**`.
        let mut b = Buffer::new("**hello**".into());
        b.goto(7, false);
        b.wrap("*", "*");
        assert_eq!(b.text, "**hello****");
        assert_eq!(b.head, 8);

        // #95: Exiting bold+italic with Ctrl+B then Ctrl+I skips `**` then `*`.
        let mut b = Buffer::new(String::new());
        b.wrap("**", "**");
        b.wrap("*", "*");
        b.edit(b.head..b.head, "hello");
        assert_eq!(b.text, "***hello***");
        b.wrap("**", "**");
        b.wrap("*", "*");
        assert_eq!(b.text, "***hello***");
        assert_eq!(b.head, b.text.len());

        // Bold nested inside italic (`*foo **bar|***`): Ctrl+B then Ctrl+I exits cleanly.
        let mut b = Buffer::new("*foo **bar***".into());
        b.goto(10, false);
        b.wrap("**", "**");
        b.wrap("*", "*");
        assert_eq!(b.text, "*foo **bar***");
        assert_eq!(b.head, b.text.len());

        // #185: Selecting formatted text including its markers unwraps instead of double-wrapping.
        for (input, marker, expected) in [
            ("**Title**", "**", "Title"),
            ("*Note*", "*", "Note"),
            (" **Title** ", "**", " Title "),
            ("***Both***", "**", "*Both*"),
            ("***Both***", "*", "**Both**"),
            ("*Note*", "**", "***Note***"),
            ("**Title**", "*", "***Title***"),
        ] {
            let mut b = Buffer::new(input.into());
            b.goto(0, false);
            b.goto(b.text.len(), true);
            b.wrap(marker, marker);
            assert_eq!(b.text, expected, "{input:?} with {marker:?}");
            b.history(false);
            assert_eq!(b.text, input);
        }
    }
}
