use super::*;

pub(super) fn previous(text: &str, at: usize) -> usize {
    text[..at]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}

pub(super) fn next(text: &str, at: usize) -> usize {
    at + text[at..].graphemes(true).next().map_or(0, str::len)
}

pub(super) fn first(b: &Buffer, row: usize) -> usize {
    let line = b.line(row);
    line.end - b.text[line].trim_start().len()
}

pub(super) fn last(b: &Buffer, row: usize) -> usize {
    let line = b.line(row);
    previous(&b.text, line.end).max(line.start)
}

fn word_class(text: &str, i: usize, key: &str) -> u8 {
    match text[i..].chars().next() {
        None => 0,
        Some(c) if c.is_whitespace() => 0,
        Some(c) if c.is_alphanumeric() || c == '_' || matches!(key, "W" | "E" | "B") => 1,
        _ => 2,
    }
}

pub(super) fn first_word_end(text: &str, key: &str) -> usize {
    let mut at = 0;
    while at < text.len() && word_class(text, at, key) == 0 {
        at = next(text, at);
    }
    while at < text.len() && word_class(text, next(text, at), key) == word_class(text, at, key) {
        at = next(text, at);
    }
    at
}

pub(super) fn word(text: &str, mut at: usize, key: &str) -> usize {
    let class = |i: usize| word_class(text, i, key);
    let left = |i| previous(text, i);
    let right = |i| next(text, i);
    match key {
        "b" | "B" => {
            at = left(at);
            while at > 0 && class(at) == 0 {
                at = left(at);
            }
            while at > 0 && class(left(at)) == class(at) {
                at = left(at);
            }
        }
        "w" | "W" => {
            let kind = class(at);
            while at < text.len() && class(at) == kind {
                at = right(at);
            }
            while at < text.len() && class(at) == 0 {
                at = right(at);
            }
        }
        _ => {
            at = right(at);
            while at < text.len() && class(at) == 0 {
                at = right(at);
            }
            while at < text.len() && class(right(at)) == class(at) {
                at = right(at);
            }
        }
    }
    at
}

fn bracket(b: &Buffer) -> Option<usize> {
    let pairs = "()[]{}";
    let (offset, open) = b.text[b.head..b.line(b.row(b.head)).end]
        .char_indices()
        .find(|(_, c)| pairs.contains(*c))?;
    let at = b.head + offset;
    let index = pairs.find(open)?;
    let close = pairs.as_bytes()[index ^ 1] as char;
    let mut depth = 0;
    let mut matches = |&(_, c): &(usize, char)| {
        if c == open {
            depth += 1;
        }
        if c == close {
            depth -= 1;
        }
        depth == 0
    };
    if index % 2 == 0 {
        b.text[at..]
            .char_indices()
            .find(&mut matches)
            .map(|(i, _)| at + i)
    } else {
        b.text[..=at]
            .char_indices()
            .rev()
            .find(matches)
            .map(|(i, _)| i)
    }
}

pub(super) fn vertical_delta(key: &str, page: isize) -> Option<isize> {
    Some(match key {
        "j" | "down" => 1,
        "k" | "up" => -1,
        "ctrl-d" => page / 2,
        "ctrl-u" => -page / 2,
        "ctrl-f" | "pagedown" => page,
        "ctrl-b" | "pageup" => -page,
        _ => return None,
    })
}

pub(super) fn target(b: &Buffer, key: &str, page: isize) -> Option<usize> {
    if let Some(delta) = vertical_delta(key, page) {
        return Some(b.vertical(delta));
    }
    let row = b.row(b.head);
    let line = b.line(row);
    let end = b.lines.len() - 1;
    Some(match key {
        "h" | "left" => b.previous().max(line.start),
        "l" | "right" => b.next().min(last(b, row)),
        "gg" => first(b, 0),
        "G" => first(b, end),
        "0" | "home" => line.start,
        "^" => first(b, row),
        "$" | "end" => last(b, row),
        "w" | "W" | "b" | "B" | "e" | "E" => word(&b.text, b.head, key),
        "%" => bracket(b)?,
        "{" | "}" => {
            let mut r = row;
            let mut blank = b.text[line].trim().is_empty();
            loop {
                let dest = if key == "{" {
                    r.saturating_sub(1)
                } else {
                    (r + 1).min(end)
                };
                if r == dest {
                    break;
                }
                r = dest;
                if !b.text[b.line(r)].trim().is_empty() {
                    blank = false;
                } else if !blank {
                    break;
                }
            }
            b.lines[r]
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn punctuation_unicode_and_nested_pairs() {
        let mut b = Buffer::new("  é.a (b(c))\n\nend".into());
        for (key, at) in [
            ("^", 2),
            ("w", 4),
            ("W", 7),
            ("%", 12),
            ("%", 7),
            ("B", 2),
            ("E", 5),
            ("}", 14),
            ("}", 15),
            ("{", 14),
            ("ctrl-u", 0),
            ("ctrl-f", 15),
        ] {
            assert_eq!(target(&b, key, 2), Some(at), "{key}");
            b.goto(at, false);
        }
        assert_eq!(first_word_end("bar", "e"), 2);
        assert_eq!(first_word_end("a b", "e"), 0);
        assert_eq!(first_word_end("foo.bar", "e"), 2);
        assert_eq!(first_word_end("foo.bar", "E"), 6);
        assert_eq!(first_word_end("  foo", "e"), 4);
        assert_eq!(first_word_end("a", "e"), 0);
        assert_eq!(first_word_end("", "e"), 0);
    }
}
