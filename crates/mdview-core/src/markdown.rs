//! Markdown -> lightweight block model.
//!
//! Parsing happens once per file load (off the UI thread for the initial
//! files). Rendering then only walks this pre-digested tree, so a frame never
//! touches the raw Markdown again.

use std::{collections::HashMap, ops::Range, sync::Arc};

use crate::{
    highlight::{Highlight, highlight},
    latex,
};

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Options,
    Parser, Tag, TagEnd,
};

/// Inline style bits.
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 1 << 1;
pub const STRIKE: u8 = 1 << 2;
pub const CODE: u8 = 1 << 3;
pub const LINK: u8 = 1 << 4;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub range: Range<usize>,
    pub style: u8,
    /// Index into `RichText::links`.
    pub link: Option<u32>,
}

/// What clicking a span of a [`RichText`] does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Link {
    /// A link's destination as written (`https://…`, `other.md#x`, `#x`,
    /// an image's URL), routed by `links::classify_link` in the app.
    Url(String),
    /// A footnote reference (`[^label]`): jumps to the `Block::Footnote`
    /// with that label, matched as pulldown-cmark matches them (ignoring
    /// case). A variant of its own, so it can't be mistaken for a heading
    /// anchor or a URL, whatever the label says.
    Footnote(String),
}

/// A run of styled text (paragraph, heading, table cell...).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RichText {
    pub text: String,
    pub spans: Vec<Span>,
    pub links: Vec<Link>,
}

impl RichText {
    /// Adds `link` to `links` and returns its index for a span.
    fn add_link(&mut self, link: Link) -> Option<u32> {
        self.links.push(link);
        Some(self.links.len() as u32 - 1)
    }

    fn push(&mut self, s: &str, style: u8, link: Option<u32>) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        let end = self.text.len();
        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && last.link == link
            && last.range.end == start
        {
            last.range.end = end;
            return;
        }
        self.spans.push(Span {
            range: start..end,
            style,
            link,
        });
    }

    /// Byte ranges of each link, in the same order as `links`... but one range
    /// per span (a link can be split by styles), paired with the link index.
    pub fn link_ranges(&self) -> (Vec<Range<usize>>, Vec<u32>) {
        let mut ranges = Vec::new();
        let mut ids = Vec::new();
        for span in &self.spans {
            if let Some(l) = span.link {
                ranges.push(span.range.clone());
                ids.push(l);
            }
        }
        (ranges, ids)
    }

    /// Appends inline math, converted to Unicode text (see `latex.rs`).
    fn push_math(&mut self, tex: &str, style: u8, link: Option<u32>) {
        let m = latex::to_unicode(tex);
        let mut pos = 0;
        for r in &m.italic {
            self.push(&m.text[pos..r.start], style, link);
            self.push(&m.text[r.clone()], style | ITALIC, link);
            pos = r.end;
        }
        self.push(&m.text[pos..], style, link);
    }

    fn trim_start(&mut self) {
        let cut = self.text.len() - self.text.trim_start().len();
        if cut == 0 {
            return;
        }
        self.text.drain(..cut);
        self.spans.retain_mut(|s| {
            s.range.start = s.range.start.saturating_sub(cut);
            s.range.end = s.range.end.saturating_sub(cut);
            s.range.start < s.range.end
        });
    }

    /// Drops the `links` no span points to (a link whose text was all
    /// trimmed away, or one carried past display math that ends right
    /// there) and renumbers the spans' links to match.
    fn drop_unused_links(&mut self) {
        let mut used = vec![false; self.links.len()];
        for s in &self.spans {
            if let Some(l) = s.link {
                used[l as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        // New index of each link: how many used links come before it.
        let renumber: Vec<u32> = used
            .iter()
            .scan(0, |n, &u| {
                let ix = *n;
                *n += u as u32;
                Some(ix)
            })
            .collect();
        for s in &mut self.spans {
            if let Some(l) = s.link.as_mut() {
                *l = renumber[*l as usize];
            }
        }
        let mut used = used.into_iter();
        self.links.retain(|_| used.next() == Some(true));
    }

    fn trim_end(&mut self) {
        let trimmed = self.text.trim_end().len();
        self.text.truncate(trimmed);
        self.spans.retain_mut(|s| {
            s.range.end = s.range.end.min(trimmed);
            s.range.start < s.range.end
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Image {
    pub url: String,
    pub alt: String,
    /// The destination of the link around the image (`[![alt](url)](link)`),
    /// as in `RichText::links`.
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Callout {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Equality and hashing compare content, so a reload can find the same
/// block in the new document (see `rows.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    Heading {
        level: u8,
        text: RichText,
        /// Anchor id, unique within the document (see [`P::unique_slug`]).
        slug: String,
    },
    Paragraph(RichText),
    Images(Vec<Image>),
    Code {
        lang: String,
        code: String,
        /// Syntax highlighting, computed once here (see `highlight.rs`).
        highlights: Vec<Highlight>,
    },
    Quote {
        callout: Option<Callout>,
        blocks: Vec<Block>,
    },
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Table {
        aligns: Vec<Align>,
        header: Vec<RichText>,
        rows: Vec<Vec<RichText>>,
    },
    Footnote {
        label: String,
        blocks: Vec<Block>,
    },
    /// Display math (`$$…$$` or a ```` ```math ```` block): LaTeX source,
    /// typeset as an image by `graphics.rs`.
    Math(Arc<str>),
    /// A ```` ```mermaid ```` block: diagram source, rendered as an image by
    /// `graphics.rs`.
    Mermaid(Arc<str>),
    Rule,
}

pub struct Document {
    pub blocks: Vec<Block>,
    /// Original byte positions, including any BOM and hidden front matter.
    pub starts: Vec<usize>,
    /// List items, table body rows and quote children keyed by top-level block.
    pub children: HashMap<usize, Vec<usize>>,
}

/// Source ranges for inline formatting in the row being edited. These offsets
/// include the delimiters so the editor can reveal them without changing text.
#[derive(Debug, PartialEq, Eq)]
pub struct EditSpan {
    pub outer: Range<usize>,
    pub inner: Range<usize>,
    pub style: u8,
}

/// Only the focused row needs source-level formatting. Keep this out of the
/// document model so loading a file doesn't allocate editor metadata.
pub fn edit_spans(src: &str) -> Vec<EditSpan> {
    let mut spans = Vec::new();
    let mut open_links: Vec<Option<(usize, usize)>> = Vec::new();
    for (event, outer) in Parser::new_ext(
        src,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_MATH,
    )
    .into_offset_iter()
    {
        if let Some(Some((_, max_end))) = open_links.last_mut()
            && !matches!(event, Event::End(TagEnd::Link))
        {
            *max_end = (*max_end).max(outer.end);
        }
        let raw = &src[outer.clone()];
        let (style, left, right) = match event {
            Event::Start(Tag::Strong) => (BOLD, 2, 2),
            Event::Start(Tag::Emphasis) => (ITALIC, 1, 1),
            Event::Start(Tag::Strikethrough) => {
                let width = if raw.starts_with("~~") { 2 } else { 1 };
                (STRIKE, width, width)
            }
            Event::Code(_) => {
                let width = raw.bytes().take_while(|&c| c == b'`').count();
                (CODE, width, width)
            }
            Event::Start(Tag::Link { link_type, .. }) => {
                if link_type == LinkType::Inline && raw.starts_with('[') {
                    let idx = spans.len();
                    spans.push(EditSpan {
                        outer: outer.clone(),
                        inner: outer.start + 1..outer.start + 1,
                        style: LINK,
                    });
                    open_links.push(Some((idx, outer.start + 1)));
                } else {
                    open_links.push(None);
                }
                continue;
            }
            Event::End(TagEnd::Link) => {
                if let Some(Some((idx, label_end))) = open_links.pop() {
                    let span = &mut spans[idx];
                    let from = label_end.min(span.outer.end);
                    if let Some(rel) = src[from..span.outer.end].find("](") {
                        span.inner = span.outer.start + 1..from + rel;
                    } else {
                        spans.remove(idx);
                    }
                }
                continue;
            }
            _ => continue,
        };
        if left + right <= outer.len() {
            let inner = outer.start + left..outer.end - right;
            spans.push(EditSpan {
                outer,
                inner,
                style,
            });
        }
    }
    spans
}

#[test]
fn edit_ranges_preserve_nested_and_multibyte_text() {
    let text = "**é and *x*** [site](url) ``a`b`` ~~gone~~";
    let spans = edit_spans(text);
    let bodies = spans
        .iter()
        .map(|s| (&text[s.inner.clone()], s.style))
        .collect::<Vec<_>>();
    assert_eq!(
        bodies,
        [
            ("é and *x*", BOLD),
            ("x", ITALIC),
            ("site", LINK),
            ("a`b", CODE),
            ("gone", STRIKE)
        ]
    );

    // URLs or titles containing `](` must not shift the link label end.
    for (src, want) in [
        ("[label](https://example.com \"a](b\")", "label"),
        ("[label](<https://example.com/?x=](y>)", "label"),
        ("[`a](b`](https://example.com \"c](d\")", "`a](b`"),
        ("[](https://example.com \"a](b\")", ""),
    ] {
        let link = edit_spans(src)
            .into_iter()
            .find(|s| s.style == LINK)
            .unwrap_or_else(|| panic!("no LINK span for {src:?}"));
        assert_eq!(&src[link.inner], want, "{src:?}");
    }
    // Reference links whose label contains `](` are not inline links.
    let ref_link = "[a `](`][r]\n\n[r]: https://example.com";
    assert!(
        edit_spans(ref_link).iter().all(|s| s.style != LINK),
        "reference link misclassified as inline LINK"
    );
}

pub fn parse(src: &str) -> Document {
    parse_document(src, false, true)
}

/// In an editable document, a single Return stays visible when the caret
/// leaves the line. CommonMark consumers keep the normal soft-break policy.
pub fn parse_editor(src: &str) -> Document {
    parse_document(src, true, true)
}

/// Same block structure and soft-break policy as [`parse_editor`], but skips
/// syntax highlighting for consumers (such as the PDF exporter) that run their
/// own highlighter.
pub fn parse_editor_plain(src: &str) -> Document {
    parse_document(src, true, false)
}

/// In Preview, a line of three or more dashes is a divider even when
/// CommonMark would use it as a heading underline.
pub fn is_dash_rule(line: &str) -> bool {
    let line = line.trim_matches([' ', '\t']);
    line.len() >= 3 && line.bytes().all(|c| c == b'-')
}

fn strip_quote_prefix(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some(rest) = trimmed.strip_prefix('>') {
            line = rest;
        } else {
            return trimmed;
        }
    }
}

/// Number of containing block quotes for a fenced line in the current buffer.
/// A literal `>` inside the fence does not introduce another container.
pub fn fence_depth(text: &str, byte: usize) -> Option<usize> {
    let src = text.trim_start_matches('\u{feff}');
    let src = &src[front_matter_len(src)..];
    let pos = byte.checked_sub(text.len() - src.len())?;
    // At EOF an unclosed block and a closing fence can have the same
    // end offset. A trailing newline extends only the unclosed block.
    let extended;
    let src = if pos == src.len() && (src.ends_with("```") || src.ends_with("~~~")) {
        extended = format!("{src}\n");
        &extended
    } else {
        src
    };
    let mut depth = 0;
    for (event, range) in Parser::new_ext(src, document_options()).into_offset_iter() {
        if range.start > pos {
            break;
        }
        match event {
            Event::Start(Tag::BlockQuote(_)) => depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => depth -= 1,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
                if pos < range.end || pos == src.len() && pos == range.end =>
            {
                return Some(depth);
            }
            _ => {}
        }
    }
    None
}

/// Whether a byte belongs to an inline code span or a code block.
pub fn is_code_at(text: &str, byte: usize) -> bool {
    let src = text.trim_start_matches('\u{feff}');
    let src = &src[front_matter_len(src)..];
    let Some(offset) = byte.checked_sub(text.len() - src.len()) else {
        return false;
    };
    Parser::new_ext(src, document_options())
        .into_offset_iter()
        .take_while(|(_, range)| range.start <= offset)
        .any(|(event, range)| {
            matches!(event, Event::Start(Tag::CodeBlock(_)) | Event::Code(_))
                && range.contains(&offset)
        })
}

fn document_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_MATH
}

fn parse_document(src: &str, preserve_lines: bool, syntax_highlight: bool) -> Document {
    let mut p = parser(src, preserve_lines, syntax_highlight);
    let mut blocks = Vec::new();
    p.blocks(&mut blocks, Capture::Root);
    Document {
        blocks,
        starts: p.starts,
        children: p.children,
    }
}

/// Source jumps need exact offsets even for headings nested in a single
/// preview row. Read only headings, using the same slug counter as Preview.
pub fn heading_offset(src: &str, anchor: &str) -> Option<usize> {
    if anchor.is_empty() {
        return None;
    }
    let anchor = anchor.to_lowercase();
    let mut p = parser(src, true, true);
    while let Some(event) = p.next() {
        if let Event::Start(tag @ Tag::Heading { .. }) = event {
            let start = p.ev[p.i - 1].1;
            let mut heading = Vec::new();
            p.block(tag, &mut heading, false);
            if matches!(heading.first(), Some(Block::Heading { slug, .. }) if *slug == anchor) {
                return Some(start);
            }
        }
    }
    None
}

fn parser(src: &str, preserve_lines: bool, syntax_highlight: bool) -> P<'_> {
    let original_len = src.len();
    // Editors on Windows like to start UTF-8 files with a byte order mark;
    // left in, it would turn a first `# Heading` into a paragraph.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    // Front matter isn't shown. pulldown-cmark's metadata-block options
    // would also swallow a `---` line, text and a `---` line anywhere in the
    // document (really a rule and a setext heading), so cut it off here and
    // parse the rest without them.
    let src = &src[front_matter_len(src)..];
    let opts = document_options();
    let prefix = original_len - src.len();
    let mut events = Vec::new();
    let mut rule = None;
    for (mut event, range) in Parser::new_ext(src, opts).into_offset_iter() {
        if preserve_lines {
            match event {
                Event::SoftBreak => event = Event::HardBreak,
                Event::Start(Tag::Heading {
                    level: HeadingLevel::H2,
                    ..
                }) => {
                    // Inspect only parser-confirmed headings. Leave ATX
                    // headings, code, tables and front matter alone.
                    let heading = src[range.clone()].trim_end_matches(['\r', '\n']);
                    if let Some((_, line)) = heading.rsplit_once('\n')
                        && is_dash_rule(strip_quote_prefix(line))
                    {
                        rule = Some(prefix + range.start + heading.len() - line.trim_start().len());
                        event = Event::Start(Tag::Paragraph);
                    }
                }
                Event::End(TagEnd::Heading(HeadingLevel::H2)) => {
                    if let Some(offset) = rule.take() {
                        events.push((Event::End(TagEnd::Paragraph), prefix + range.start));
                        events.push((Event::Rule, offset));
                        continue;
                    }
                }
                _ => {}
            }
        }
        events.push((event, prefix + range.start));
    }
    P {
        starts: Vec::new(),
        children: HashMap::new(),
        ev: events,
        i: 0,
        slugs: HashMap::new(),
        syntax_highlight,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Capture {
    Root,
    Quote,
    None,
}

struct P<'a> {
    starts: Vec<usize>,
    children: HashMap<usize, Vec<usize>>,
    ev: Vec<(Event<'a>, usize)>,
    i: usize,
    /// Every heading slug handed out so far (nested headings included),
    /// with how many times its base slug was repeated.
    slugs: HashMap<String, usize>,
    syntax_highlight: bool,
}

fn is_inline(ev: &Event) -> bool {
    match ev {
        Event::Text(_)
        | Event::Code(_)
        | Event::InlineHtml(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::FootnoteReference(_)
        | Event::TaskListMarker(_)
        | Event::InlineMath(_)
        | Event::DisplayMath(_) => true,
        Event::Start(t) => matches!(
            t,
            Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::Superscript
                | Tag::Subscript
        ),
        Event::End(t) => matches!(
            t,
            TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image
                | TagEnd::Superscript
                | TagEnd::Subscript
        ),
        _ => false,
    }
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<&Event<'a>> {
        self.ev.get(self.i).map(|(ev, _)| ev)
    }

    fn next(&mut self) -> Option<Event<'a>> {
        let e = self.ev.get_mut(self.i)?;
        self.i += 1;
        Some(std::mem::replace(&mut e.0, Event::SoftBreak))
    }

    /// Parse blocks until the enclosing container's End event (consumed) or EOF.
    fn blocks(&mut self, out: &mut Vec<Block>, capture: Capture) {
        while let Some(ev) = self.peek() {
            let start = self.ev[self.i].1;
            // Record each block's exact source offset (a single paragraph split by
            // display math can emit several blocks with distinct starts).
            let mut starts = Vec::new();
            let before = out.len();
            if is_inline(ev) {
                // Tight list items emit inline content without a Paragraph.
                self.paragraph(out, &mut starts);
            } else {
                match self.next().unwrap() {
                    Event::End(_) => return,
                    Event::Start(Tag::Paragraph) => {
                        self.paragraph(out, &mut starts);
                        self.next(); // End(Paragraph)
                    }
                    Event::Start(tag) => self.block(tag, out, capture == Capture::Root),
                    Event::Rule => out.push(Block::Rule),
                    _ => {}
                }
            }
            let emitted = out.len() - before;
            if emitted > 0 {
                if starts.len() != emitted {
                    starts.clear();
                    starts.resize(emitted, start);
                }
                match capture {
                    Capture::Root => self.starts.extend(starts),
                    Capture::Quote => self
                        .children
                        .entry(self.starts.len())
                        .or_default()
                        .extend(starts),
                    Capture::None => {}
                }
            }
        }
    }

    fn block(&mut self, tag: Tag<'a>, out: &mut Vec<Block>, root: bool) {
        match tag {
            Tag::Heading { level, .. } => {
                let (mut text, _, _) = self.inlines(false, &mut Open::default());
                self.next();
                text.trim_end();
                text.drop_unused_links();
                let slug = self.unique_slug(slugify(&text.text));
                out.push(Block::Heading {
                    level: heading_level(level),
                    text,
                    slug,
                });
            }
            Tag::BlockQuote(kind) => {
                let mut blocks = Vec::new();
                self.blocks(
                    &mut blocks,
                    if root { Capture::Quote } else { Capture::None },
                );
                let callout = kind.map(|k| match k {
                    BlockQuoteKind::Note => Callout::Note,
                    BlockQuoteKind::Tip => Callout::Tip,
                    BlockQuoteKind::Important => Callout::Important,
                    BlockQuoteKind::Warning => Callout::Warning,
                    BlockQuoteKind::Caution => Callout::Caution,
                });
                out.push(Block::Quote { callout, blocks });
            }
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => {
                        l.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let mut code = String::new();
                while let Some(ev) = self.next() {
                    match ev {
                        Event::Text(t) => code.push_str(&t),
                        Event::End(_) => break,
                        _ => {}
                    }
                }
                if code.ends_with('\n') {
                    code.pop();
                }
                if lang.eq_ignore_ascii_case("math") {
                    out.push(Block::Math(code.into()));
                    return;
                }
                if lang.eq_ignore_ascii_case("mermaid") {
                    out.push(Block::Mermaid(code.into()));
                    return;
                }
                let highlights = if self.syntax_highlight {
                    highlight(&lang, &code)
                } else {
                    Vec::new()
                };
                out.push(Block::Code {
                    lang,
                    code,
                    highlights,
                });
            }
            Tag::List(start) => {
                let mut items = Vec::new();
                while let Some(ev) = self.next() {
                    match ev {
                        Event::Start(Tag::Item) => {
                            if root {
                                self.children
                                    .entry(self.starts.len())
                                    .or_default()
                                    .push(self.ev[self.i - 1].1);
                            }
                            let mut checked = None;
                            // Tight: Item, TaskListMarker. Loose: Item, Paragraph, TaskListMarker.
                            if let Some(Event::TaskListMarker(c)) = self.peek() {
                                checked = Some(*c);
                                self.i += 1;
                            } else if matches!(self.peek(), Some(Event::Start(Tag::Paragraph)))
                                && let Some((Event::TaskListMarker(c), _)) = self.ev.get(self.i + 1)
                            {
                                checked = Some(*c);
                                // Overwrite in place instead of Vec::remove so
                                // large loose task lists stay O(N).
                                self.ev[self.i + 1].0 = Event::Text(CowStr::Borrowed(""));
                            }
                            let mut blocks = Vec::new();
                            self.blocks(&mut blocks, Capture::None);
                            items.push(ListItem { checked, blocks });
                        }
                        _ => break, // End(List)
                    }
                }
                out.push(Block::List { start, items });
            }
            Tag::Table(aligns) => {
                let aligns = aligns
                    .into_iter()
                    .map(|a| match a {
                        Alignment::None => Align::None,
                        Alignment::Left => Align::Left,
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                    })
                    .collect();
                let mut header = Vec::new();
                let mut rows = Vec::new();
                while let Some(ev) = self.next() {
                    match ev {
                        Event::Start(Tag::TableHead) => header = self.cells(),
                        Event::Start(Tag::TableRow) => {
                            if root {
                                self.children
                                    .entry(self.starts.len())
                                    .or_default()
                                    .push(self.ev[self.i - 1].1);
                            }
                            rows.push(self.cells());
                        }
                        Event::End(TagEnd::Table) => break,
                        _ => {}
                    }
                }
                out.push(Block::Table {
                    aligns,
                    header,
                    rows,
                });
            }
            Tag::FootnoteDefinition(label) => {
                let mut blocks = Vec::new();
                self.blocks(&mut blocks, Capture::None);
                out.push(Block::Footnote {
                    label: label.to_string(),
                    blocks,
                });
            }
            Tag::HtmlBlock => self.skip_to_end(),
            // Anything else we don't specifically render: keep its children.
            _ => self.blocks(out, Capture::None),
        }
    }

    /// `base`, or, if a heading earlier in the document (at any level or
    /// nesting depth) already has that slug, `base-1`, `base-2`... GitHub's
    /// rule (`github-slugger`): the counter is kept per base slug and skips
    /// suffixes that are taken already, so `# Setup 1` followed by two
    /// `# Setup` gives `setup-1`, `setup`, `setup-2`. Every slug in a
    /// document is unique.
    fn unique_slug(&mut self, base: String) -> String {
        let mut slug = base.clone();
        while self.slugs.contains_key(&slug) {
            let n = self.slugs.get_mut(&base).expect("base slug was seen");
            *n += 1;
            slug = format!("{base}-{n}");
        }
        self.slugs.insert(slug.clone(), 0);
        slug
    }

    fn skip_to_end(&mut self) {
        let mut depth = 0;
        while let Some(ev) = self.next() {
            match ev {
                Event::Start(_) => depth += 1,
                Event::End(_) if depth == 0 => return,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
    }

    fn cells(&mut self) -> Vec<RichText> {
        let mut cells = Vec::new();
        while let Some(ev) = self.next() {
            match ev {
                Event::Start(Tag::TableCell) => {
                    let (rich, _, _) = self.inlines(false, &mut Open::default());
                    self.next();
                    cells.push(rich);
                }
                _ => break, // End(TableHead | TableRow)
            }
        }
        cells
    }

    /// A paragraph's inline content. Display math (`$$…$$`) splits it: the
    /// text before and after become paragraphs and the math its own block.
    /// Emphasis and links open across the formula carry on after it.
    fn paragraph(&mut self, out: &mut Vec<Block>, starts: &mut Vec<usize>) {
        let mut open = Open::default();
        loop {
            let before = out.len();
            let (rich, images, first_offset) = self.inlines(true, &mut open);
            push_paragraph(out, rich, images);
            if out.len() > before {
                starts.push(first_offset.unwrap_or(0));
            }
            match self.peek() {
                Some(Event::DisplayMath(_)) => {
                    let math_start = self.ev[self.i].1;
                    if let Some(Event::DisplayMath(tex)) = self.next() {
                        // pulldown-cmark normalizes CRLF in code blocks but
                        // not here: make the source independent of the
                        // file's line endings.
                        let tex = tex.trim();
                        out.push(Block::Math(if tex.contains('\r') {
                            tex.replace("\r\n", "\n").replace('\r', "\n").into()
                        } else {
                            tex.into()
                        }));
                        starts.push(math_start);
                    }
                }
                Some(ev) if is_inline(ev) => {}
                _ => return,
            }
        }
    }

    /// Consume inline events. Stops (without consuming) at the first
    /// non-inline event, or at display math when `split_display` is set.
    /// Starts with the formatting in `open` and leaves what's still open at
    /// the end there, for the text after the display math.
    ///
    /// The images come back only when they are all the content shows
    /// (besides whitespace): images, each maybe inside a link whose text is
    /// only that image. Any other text, link text or footnote reference
    /// means `None`, and the images stay in `RichText` as their fallbacks.
    fn inlines(
        &mut self,
        split_display: bool,
        open: &mut Open,
    ) -> (RichText, Option<Vec<Image>>, Option<usize>) {
        let mut rich = RichText::default();
        let mut images = Vec::new();
        let mut first_offset = None;
        // Visible content other than images: text (in a link or not), code,
        // math, footnote references, task markers.
        let mut other = false;
        let Open {
            mut style,
            mut counts,
            link: mut target,
        } = std::mem::take(open);
        // A link still open after display math links this text too, with an
        // entry in this `RichText`'s own `links`.
        let mut link: Option<u32> = target.clone().and_then(|t| rich.add_link(t));
        let mut image: Option<Image> = None;
        // Images nested inside the open image's description.
        let mut nested_images = 0u32;

        fn bit(idx: usize) -> u8 {
            1 << idx
        }

        while let Some(ev) = self.peek() {
            if !is_inline(ev)
                || (split_display && image.is_none() && matches!(ev, Event::DisplayMath(_)))
            {
                break;
            }
            let ev_offset = self.ev[self.i].1;
            let ev = self.next().unwrap();
            if first_offset.is_none()
                && !matches!(ev, Event::SoftBreak | Event::HardBreak | Event::End(_))
                && !matches!(&ev, Event::Text(t) if t.trim().is_empty())
            {
                first_offset = Some(ev_offset);
            }
            // Inside an image description everything is alt text: keep the
            // text of code, math, links and nested images, drop the markup.
            if let Some(img) = image.as_mut() {
                match ev {
                    Event::Text(t) | Event::Code(t) => img.alt.push_str(&t),
                    Event::InlineMath(t) | Event::DisplayMath(t) => {
                        img.alt.push_str(&latex::to_unicode(&t).text)
                    }
                    Event::SoftBreak | Event::HardBreak => img.alt.push(' '),
                    Event::Start(Tag::Image { .. }) => nested_images += 1,
                    Event::End(TagEnd::Image) if nested_images > 0 => nested_images -= 1,
                    Event::End(TagEnd::Image) => {
                        let img = image.take().unwrap();
                        // Keep a textual fallback in the flow; the paragraph
                        // becomes a pure image block if that's all there is.
                        let label = if img.alt.is_empty() {
                            "image"
                        } else {
                            &img.alt
                        };
                        let label = format!("[{label}]");
                        if link.is_none() {
                            let l = rich.add_link(Link::Url(img.url.clone()));
                            rich.push(&label, style | LINK, l);
                        } else {
                            rich.push(&label, style, link);
                        }
                        images.push(img);
                    }
                    _ => {}
                }
                continue;
            }
            let mut toggle = |idx: usize, on: bool, style: &mut u8| {
                if on {
                    counts[idx] += 1;
                } else {
                    counts[idx] = counts[idx].saturating_sub(1);
                }
                if counts[idx] > 0 {
                    *style |= bit(idx);
                } else {
                    *style &= !bit(idx);
                }
            };
            match ev {
                Event::Text(t) => {
                    other |= !t.trim().is_empty();
                    rich.push(&t, style, link)
                }
                Event::Code(t) => {
                    other |= !t.trim().is_empty();
                    rich.push(&t, style | CODE, link)
                }
                Event::InlineMath(t) | Event::DisplayMath(t) => {
                    let before = rich.text.len();
                    rich.push_math(&t, style, link);
                    other |= !rich.text[before..].trim().is_empty();
                }
                Event::InlineHtml(h) => {
                    if is_br(&h) {
                        rich.push("\n", style, link);
                    }
                }
                Event::SoftBreak => rich.push(" ", style, link),
                Event::HardBreak => rich.push("\n", style, link),
                Event::FootnoteReference(l) => {
                    // Its own link even inside another link, so it always
                    // jumps to the footnote; the enclosing link carries on
                    // after it. (pulldown-cmark doesn't nest them today.)
                    other = true;
                    let text = format!("[{l}]");
                    let l = rich.add_link(Link::Footnote(l.into_string()));
                    rich.push(&text, style | LINK, l);
                }
                Event::TaskListMarker(c) => {
                    other = true;
                    rich.push(if c { "☑ " } else { "☐ " }, style, link);
                }
                Event::Start(Tag::Strong) => toggle(0, true, &mut style),
                Event::End(TagEnd::Strong) => toggle(0, false, &mut style),
                Event::Start(Tag::Emphasis) => toggle(1, true, &mut style),
                Event::End(TagEnd::Emphasis) => toggle(1, false, &mut style),
                Event::Start(Tag::Strikethrough) => toggle(2, true, &mut style),
                Event::End(TagEnd::Strikethrough) => toggle(2, false, &mut style),
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }) => {
                    // `<me@example.com>` comes without its scheme; without
                    // one, `render::open_link` would look for a local file.
                    let t = Link::Url(if link_type == LinkType::Email {
                        format!("mailto:{dest_url}")
                    } else {
                        dest_url.to_string()
                    });
                    link = rich.add_link(t.clone());
                    target = Some(t);
                    style |= LINK;
                }
                Event::End(TagEnd::Link) => {
                    link = None;
                    target = None;
                    style &= !LINK;
                }
                Event::Start(Tag::Image { dest_url, .. }) => {
                    image = Some(Image {
                        url: dest_url.to_string(),
                        alt: String::new(),
                        link: match target.as_ref() {
                            Some(Link::Url(u)) => Some(u.clone()),
                            _ => None,
                        },
                    });
                }
                _ => {}
            }
        }
        *open = Open {
            style,
            counts,
            link: target,
        };
        let images = (!images.is_empty() && !other).then_some(images);
        (rich, images, first_offset)
    }
}

/// Inline formatting open at some point of a paragraph. Display math splits
/// a paragraph into several `RichText`s (issue #22); this carries over from
/// one to the next, so the text after a formula keeps its emphasis and link.
#[derive(Default)]
struct Open {
    style: u8,
    /// Open strong, emphasis and strikethrough markers. `usize` so that any
    /// nesting depth (issue #39) still matches openers to closers exactly.
    counts: [usize; 3],
    /// The enclosing link's target.
    link: Option<Link>,
}

/// Length of the YAML (`---`) or TOML (`+++`) front matter at the start of
/// `src`, including its closing line; 0 if there is none. Same rules as
/// pulldown-cmark's metadata blocks: an opening line of exactly three
/// delimiters (plus whitespace), a first line that is neither blank nor the
/// closing line, and a closing line of exactly three delimiters (or `...`
/// for YAML) followed only by spaces.
fn front_matter_len(src: &str) -> usize {
    let delim = match src.as_bytes().first() {
        Some(b'-') => "---",
        Some(b'+') => "+++",
        _ => return 0,
    };
    let mut lines = src.split_inclusive('\n');
    let Some(rest) = lines.next().and_then(|l| l.strip_prefix(delim)) else {
        return 0;
    };
    if !rest.bytes().all(|b| b.is_ascii_whitespace()) {
        return 0;
    }
    // Length of `line` up to the end of its line ending if it closes the
    // block. (Lines are split at `\n` only, like pulldown-cmark does, but a
    // lone `\r` also ends a closing line.)
    let closing = |line: &str| {
        let rest = line
            .strip_prefix(delim)
            .or_else(|| (delim == "---").then(|| line.strip_prefix("...")).flatten())?
            .trim_start_matches(' ');
        let eol = if rest.starts_with("\r\n") {
            2
        } else if rest.starts_with(['\r', '\n']) {
            1
        } else if rest.is_empty() {
            0
        } else {
            return None;
        };
        Some(line.len() - rest.len() + eol)
    };
    let mut len = delim.len() + rest.len();
    for (i, line) in lines.enumerate() {
        let close = closing(line);
        if i == 0
            && (close.is_some()
                || line
                    .trim_start_matches([' ', '\t'])
                    .starts_with(['\n', '\r']))
        {
            return 0;
        }
        if let Some(n) = close {
            return len + n;
        }
        len += line.len();
    }
    0
}

/// `<br>`, `<br/>`, `<br />`, `<BR >`...
fn is_br(html: &str) -> bool {
    html.strip_prefix('<')
        .and_then(|h| h.strip_suffix('>'))
        .map(|h| h.trim_end().strip_suffix('/').unwrap_or(h).trim_end())
        .is_some_and(|h| h.eq_ignore_ascii_case("br"))
}

/// `images` is `Some` when the paragraph is made only of images (see
/// `P::inlines`): it becomes an image block.
fn push_paragraph(out: &mut Vec<Block>, mut rich: RichText, images: Option<Vec<Image>>) {
    if let Some(images) = images {
        out.push(Block::Images(images));
        return;
    }
    rich.trim_start();
    rich.trim_end();
    rich.drop_unused_links();
    if !rich.text.is_empty() {
        out.push(Block::Paragraph(rich));
    }
}

/// Whether two footnote labels match under pulldown-cmark's Unicode case
/// folding (`unicase::UniCase::unicode`), matching `ß`/`ẞ` with `SS` without
/// conflating Turkish dotless `ı` with `i`.
pub fn footnote_labels_match(a: &str, b: &str) -> bool {
    unicase::UniCase::unicode(a) == unicase::UniCase::unicode(b)
}

fn heading_level(l: HeadingLevel) -> u8 {
    match l {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// GitHub-style anchor slug.
pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            out.extend(c.to_lowercase());
        } else if c == ' ' {
            out.push('-');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rt.links`, with footnotes written as `[^label]`.
    fn links(rt: &RichText) -> Vec<String> {
        rt.links
            .iter()
            .map(|l| match l {
                Link::Url(u) => u.clone(),
                Link::Footnote(f) => format!("[^{f}]"),
            })
            .collect()
    }

    #[test]
    fn dash_rule_requires_a_line_of_at_least_three_hyphens() {
        for line in ["", "-", "--", "a---", "---b", "-=-", "--- #"] {
            assert!(!is_dash_rule(line));
        }
        assert!(is_dash_rule("  ---\t"));
    }

    #[test]
    fn dash_rule_inside_blockquote_and_callout_stays_rule() {
        // #110: `---` directly below prose inside blockquotes and callouts must
        // become a Paragraph + Block::Rule rather than a setext H2 heading.
        let doc = parse_editor("> First line\n> ---\n> Second line");
        assert!(
            matches!(
                doc.blocks.as_slice(),
                [Block::Quote { callout: None, blocks }]
                    if matches!(
                        blocks.as_slice(),
                        [Block::Paragraph(_), Block::Rule, Block::Paragraph(_)]
                    )
            ),
            "expected quoted Paragraph + Rule + Paragraph, got: {:?}",
            doc.blocks
        );

        let nested = parse_editor("> > Deep\n> > ---");
        assert!(
            matches!(
                nested.blocks.as_slice(),
                [Block::Quote { callout: None, blocks: outer }]
                    if matches!(
                        outer.as_slice(),
                        [Block::Quote { callout: None, blocks: inner }]
                            if matches!(inner.as_slice(), [Block::Paragraph(_), Block::Rule])
                    )
            ),
            "expected nested quoted Paragraph + Rule, got: {:?}",
            nested.blocks
        );

        let callout = parse_editor("> [!NOTE]\n> First line\n> ---");
        assert!(
            matches!(
                callout.blocks.as_slice(),
                [Block::Quote { callout: Some(Callout::Note), blocks }]
                    if matches!(blocks.as_slice(), [Block::Paragraph(_), Block::Rule])
            ),
            "expected callout Paragraph + Rule, got: {:?}",
            callout.blocks
        );
    }

    #[test]
    fn edit_spans_ignore_markdown_delimiters_inside_math() {
        // #111: Inline and display math must not emit emphasis, strike, or link spans.
        let math_only =
            r"Compute $2*x + 3*y$ and $\text{Fig.}~1~$ and $[a](b)$ and $$**x**$$ here.";
        assert!(
            edit_spans(math_only).is_empty(),
            "expected no edit spans inside math: {:?}",
            edit_spans(math_only)
        );

        let mixed = "Compute $2*x + 3*y$ and **bold** and [ok](https://example.org).";
        let spans = edit_spans(mixed);
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert_eq!(spans[0].style, BOLD);
        assert_eq!(&mixed[spans[0].inner.clone()], "bold");
        assert_eq!(spans[1].style, LINK);
        assert_eq!(&mixed[spans[1].inner.clone()], "ok");
    }

    #[test]
    fn dash_rule_offsets_after_other_blocks() {
        let src = "## Earlier\n\nA\n---\nB\n----\nC";
        let doc = parse_editor(src);
        assert_eq!(doc.starts, [0, 12, 14, 18, 20, 25]);
        assert!(matches!(
            doc.blocks.as_slice(),
            [
                Block::Heading { .. },
                Block::Paragraph(_),
                Block::Rule,
                Block::Paragraph(_),
                Block::Rule,
                Block::Paragraph(_)
            ]
        ));
    }

    #[test]
    fn dash_rule_below_prose_keeps_styles_lines_and_source_offsets() {
        let src =
            "\u{feff}---\r\ntitle: test\r\n---\r\nFirst\r\n**second**\r\n  ----  \r\n## Below";
        let doc = parse_editor(src);
        assert!(matches!(
            doc.blocks.as_slice(),
            [Block::Paragraph(t), Block::Rule, Block::Heading { level: 2, .. }]
                if t.text == "First\nsecond" && t.spans.iter().any(|s| s.style & BOLD != 0)
        ));
        assert_eq!(
            doc.starts,
            [
                src.find("First").unwrap(),
                src.find("----").unwrap(),
                src.find("##").unwrap()
            ]
        );
        assert!(matches!(
            parse("Title\n---").blocks.as_slice(),
            [Block::Heading { level: 2, .. }]
        ));
        assert!(matches!(
            parse_editor("Title\n===\n\n```\ntext\n---\n```").blocks.as_slice(),
            [Block::Heading { level: 1, .. }, Block::Code { code, .. }] if code == "text\n---"
        ));
    }

    /// Each block as `m:tex` or the paragraph's spans as `text@STYLES>link`.
    fn split_blocks(src: &str) -> Vec<String> {
        parse(src)
            .blocks
            .iter()
            .map(|b| match b {
                Block::Math(t) => format!("m:{t}"),
                Block::Paragraph(p) => {
                    let all = links(p);
                    let spans: Vec<String> = p
                        .spans
                        .iter()
                        .map(|s| {
                            let mut tag = String::new();
                            for (bit, c) in [(BOLD, 'B'), (ITALIC, 'I'), (STRIKE, 'S'), (LINK, 'L')]
                            {
                                if s.style & bit != 0 {
                                    tag.push(c);
                                }
                            }
                            let link = s
                                .link
                                .map_or(String::new(), |l| format!(">{}", all[l as usize]));
                            format!("{}@{tag}{link}", &p.text[s.range.clone()])
                        })
                        .collect();
                    format!("p:{} links={}", spans.join("|"), all.join(","))
                }
                Block::Footnote { .. } => "footnote".into(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn display_math_keeps_nested_formatting_across_several_formulas() {
        assert_eq!(
            split_blocks("~~struck $$x^2$$ still struck~~ plain"),
            [
                "p:struck@S links=",
                "m:x^2",
                "p:still struck@S| plain@ links="
            ]
        );
        assert_eq!(
            split_blocks("**[before $$x^2$$ *mid* $$y^2$$ after](https://e.com)** end"),
            [
                "p:before@BL>https://e.com links=https://e.com",
                "m:x^2",
                "p:mid@BIL>https://e.com links=https://e.com",
                "m:y^2",
                "p:after@BL>https://e.com| end@ links=https://e.com",
            ]
        );
        // Formulas right at the start or end of the formatting.
        assert_eq!(
            split_blocks("a **$$x$$ b** c"),
            ["p:a@ links=", "m:x", "p:b@B| c@ links="]
        );
        assert_eq!(
            split_blocks("a **b $$x$$** c"),
            ["p:a @|b@B links=", "m:x", "p:c@ links="]
        );
        assert_eq!(
            split_blocks("[$$x$$ b](u) c"),
            ["m:x", "p:b@L>u| c@ links=u"]
        );
        assert_eq!(
            split_blocks("[b $$x$$](u) c"),
            ["p:b@L>u links=u", "m:x", "p:c@ links="]
        );
        // A footnote reference and a link between two formulas keep their
        // own targets inside the carried emphasis.
        assert_eq!(
            split_blocks("*a $$x$$ b[^n] [l](u) $$y$$ c*\n\n[^n]: N\n"),
            [
                "p:a@I links=",
                "m:x",
                "p:b@I|[n]@IL>[^n]| @I|l@IL>u links=[^n],u",
                "m:y",
                "p:c@I links=",
                "footnote",
            ]
        );
        // A link whose carried text is all trimmed away leaves no entry.
        assert_eq!(
            split_blocks("[a $$x$$ ](u) c"),
            ["p:a@L>u links=u", "m:x", "p:c@ links="]
        );
        // Nothing leaks into the next paragraph.
        assert_eq!(
            split_blocks("**a $$x$$\n\nb"),
            ["p:**a@ links=", "m:x", "p:b@ links="]
        );
    }

    #[test]
    fn deep_emphasis_nesting_keeps_styles() {
        // Issue #39: the per-style nesting counters were `u8`, so 256 nested
        // markers overflowed (a panic in debug, styles dropped in release).
        let n = 300;
        let style_of = |src: String| {
            let doc = parse(&src);
            let Block::Paragraph(p) = &doc.blocks[0] else {
                panic!("expected a paragraph")
            };
            p.spans
                .iter()
                .map(|s| (p.text[s.range.clone()].to_string(), s.style))
                .collect::<Vec<_>>()
        };
        let wrap = |m: &str| format!("a {}x{} b", m.repeat(n), m.repeat(n));
        let expect = |style: u8| vec![("a ".to_string(), 0), ("x".into(), style), (" b".into(), 0)];
        assert_eq!(style_of(wrap("**")), expect(BOLD));
        assert_eq!(style_of(wrap("__")), expect(BOLD));
        // Strikethrough doesn't nest in GFM; check it still applies deep down.
        let src = format!("a {}~~x~~{} b", "**".repeat(n), "**".repeat(n));
        assert_eq!(style_of(src), expect(BOLD | STRIKE));
        // `*` runs mix strong and emphasis: odd counts leave one emphasis.
        let src = format!("a {}x{} b", "*".repeat(2 * n + 1), "*".repeat(2 * n + 1));
        assert_eq!(style_of(src), expect(BOLD | ITALIC));
    }

    #[test]
    fn source_fence_context() {
        assert_eq!(fence_depth("```", 0), Some(0));
        for closed in ["  ```\n  x\n  ```", "~~~\nx\n~~~\n"] {
            assert_eq!(fence_depth(closed, closed.trim_end().len()), None);
        }
        let nested = "> > ~~~\n> > - literal";
        assert_eq!(fence_depth(nested, nested.len()), Some(2));
        let after_quote = "> quote\n\n```\n  literal";
        assert_eq!(fence_depth(after_quote, after_quote.len()), Some(0));
        let after_front = "---\ntitle: hi\n---\n```\nitem\n```\n";
        assert_eq!(
            fence_depth(after_front, after_front.find("item").unwrap()),
            Some(0)
        );
        for text in ["~~~\n- x", "\u{feff}---\ntitle: hi\n---\n```md\n* x"] {
            assert_eq!(fence_depth(text, text.len()), Some(0));
            assert_eq!(fence_depth(text, text.len() - 1), Some(0));
        }
        for text in ["- `abc`", "```\nfoo\n```\n- bar", "    - indented"] {
            assert_eq!(fence_depth(text, text.len() - 1), None);
        }
        assert_eq!(fence_depth("---\ntitle: hi\n---\n```\n", 4), None);
    }

    #[test]
    fn source_heading_uses_editor_slugs_and_nested_offsets() {
        let src = "Title\n---\n\n# First\n\n> - parent\n>   ## **First**";
        assert_eq!(heading_offset(src, "title"), None);
        assert_eq!(heading_offset(src, "FIRST-1"), src.find("##"));
        assert_eq!(heading_offset(src, "first"), src.find("# First"));
        assert_eq!(heading_offset(src, ""), None);
    }

    #[test]
    fn image_completion_code_context() {
        assert!(is_code_at("`a`", 0));
        assert!(!is_code_at("---\ntitle: Example\n---\n`a`", 5));
        let in_code = |s: &str| is_code_at(s, s.rfind('(').unwrap());
        assert!(in_code("Example: `![a](i)`"));
        assert!(in_code(
            "\u{feff}---\ntitle: Example\n---\n``multi\n`![a](i)``"
        ));
        assert!(!in_code("`code` ![`alt`](i) `more`"));
        assert!(!in_code("\\`![a](i)`"));
        assert!(!in_code("`unmatched ![a](i)"));
        assert!(in_code("```md\n![a]("));
        assert!(in_code("> ~~~~\n> ~~~\n> ![a]("));
        assert!(!in_code("```md\ncode\n```\n![a]("));
        assert!(!in_code("paragraph\n![a]("));
    }

    #[test]
    fn image_description_is_alt_text() {
        // Code, math, links, line breaks and nested images inside an image's
        // description used to leak into the paragraph (or replace the outer
        // image); they are all part of the alt text.
        let doc = parse("![a `b` *c* [l](u) ![n](m) $x$\nd](img.png)\n\n![p\n$$q$$ r](s.png)");
        let alts: Vec<(&str, &str)> = doc
            .blocks
            .iter()
            .flat_map(|b| match b {
                Block::Images(imgs) => imgs.iter().map(|i| (i.url.as_str(), i.alt.as_str())),
                other => panic!("expected only images, got {other:?}"),
            })
            .collect();
        assert_eq!(alts, [("img.png", "a b c l n x d"), ("s.png", "p q r")]);

        let doc = parse("see ![a `b`](i.png) [![c](j.png) d](u)");
        let Block::Paragraph(p) = &doc.blocks[0] else {
            panic!("expected a paragraph")
        };
        assert_eq!(p.text, "see [a b] [c] d");
        assert_eq!(links(p), ["i.png", "u"]);
    }

    #[test]
    fn images_next_to_links_or_footnotes_stay_a_paragraph() {
        // Image fallbacks are links too, so a paragraph of images and links
        // (or footnote references) used to become an image block and drop
        // the links.
        for (src, text, links) in [
            (
                "[Docs](https://example.com) ![logo](logo.png)",
                "Docs [logo]",
                vec![
                    Link::Url("https://example.com".into()),
                    Link::Url("logo.png".into()),
                ],
            ),
            (
                "![icon](icon.png) [Click here](page.md)",
                "[icon] Click here",
                vec![Link::Url("icon.png".into()), Link::Url("page.md".into())],
            ),
            (
                "![fig](fig.png)[^1]\n\n[^1]: Note.",
                "[fig][1]",
                vec![Link::Url("fig.png".into()), Link::Footnote("1".into())],
            ),
            (
                "![a](a.png) <me@x.y>",
                "[a] me@x.y",
                vec![Link::Url("a.png".into()), Link::Url("mailto:me@x.y".into())],
            ),
            (
                "![a](a.png) `code`",
                "[a] code",
                vec![Link::Url("a.png".into())],
            ),
            ("![a](a.png) $x$", "[a] x", vec![Link::Url("a.png".into())]),
            (
                "[![a](a.png) more](u)",
                "[a] more",
                vec![Link::Url("u".into())],
            ),
        ] {
            let doc = parse(src);
            let Block::Paragraph(p) = &doc.blocks[0] else {
                panic!("{src:?}: expected a paragraph, got {:?}", doc.blocks[0])
            };
            assert_eq!(p.text, text, "{src:?}");
            assert_eq!(p.links, links, "{src:?}");
        }
        // Images alone, linked or not, with whitespace, emphasis or empty
        // link text around them, are still an image block.
        for src in [
            "![a](a.png) ![b](b.png)",
            "[![a](a.png)](u)",
            "[![a](a.png)](u) [![b](b.png)](v)\n![c](c.png)",
            "*![a](a.png)* [ ](u)",
        ] {
            let doc = parse(src);
            assert!(
                matches!(&doc.blocks[..], [Block::Images(_)]),
                "{src:?}: {:?}",
                doc.blocks
            );
        }
    }

    #[test]
    fn linked_images_keep_their_link() {
        let doc = parse(
            "[![Logo](logo.png)](docs.md)\n\n\
             [![A](a.svg)](https://a.example) [![B](b.svg)](https://b.example) ![C](c.png)\n\n\
             [![M](m.png)](<me@x.y>)\n\n\
             [![N ![nested](n2.png)](n.png)](#top)",
        );
        let images: Vec<Vec<(&str, Option<&str>)>> = doc
            .blocks
            .iter()
            .map(|b| match b {
                Block::Images(imgs) => imgs
                    .iter()
                    .map(|i| (i.url.as_str(), i.link.as_deref()))
                    .collect(),
                other => panic!("expected only images, got {other:?}"),
            })
            .collect();
        assert_eq!(
            images,
            [
                &[("logo.png", Some("docs.md"))][..],
                &[
                    ("a.svg", Some("https://a.example")),
                    ("b.svg", Some("https://b.example")),
                    ("c.png", None),
                ],
                &[("m.png", Some("me@x.y"))],
                &[("n.png", Some("#top"))],
            ]
        );
    }

    #[test]
    fn front_matter_only_at_the_start() {
        fn texts(src: &str) -> Vec<String> {
            parse(src)
                .blocks
                .iter()
                .map(|b| match b {
                    Block::Heading { level, text, .. } => format!("h{level}:{}", text.text),
                    Block::Paragraph(p) => format!("p:{}", p.text),
                    Block::Rule => "hr".into(),
                    other => format!("{other:?}"),
                })
                .collect()
        }
        // Front matter is hidden...
        assert_eq!(texts("---\ntitle: x\n---\nText"), ["p:Text"]);
        assert_eq!(texts("---\r\na: 1\r\n...\r\nText"), ["p:Text"]);
        assert_eq!(texts("+++ \nb = 2\n+++  \n# H"), ["h1:H"]);
        assert_eq!(texts("---\na\n\nb\n---\n"), Vec::<String>::new());
        // ...but only at the very start: later it's a rule and a heading.
        assert_eq!(
            texts("Intro\n\n---\ntitle: x\n---\n\nAfter"),
            ["p:Intro", "hr", "h2:title: x", "p:After"]
        );
        assert_eq!(texts("# H\n\n+++\nb\n+++\n"), ["h1:H", "p:+++ b +++"]);
        // Not front matter: blank or closing first line, wrong delimiters,
        // indentation, never closed.
        assert_eq!(texts("---\n\nx\n---\n"), ["hr", "h2:x"]);
        assert_eq!(texts("---\n---\n"), ["hr", "hr"]);
        assert_eq!(texts("----\nx\n----\n"), ["hr", "h2:x"]);
        assert_eq!(texts("--- x\ny\n---\n"), ["h2:--- x y"]);
        assert_eq!(texts("---\nx\n ---\n"), ["hr", "h2:x"]);
        assert_eq!(texts("---\nx\n----\n"), ["hr", "h2:x"]);
        assert_eq!(texts("+++\nx\n...\n"), ["p:+++ x ..."]);
        assert_eq!(texts("---\nx\n"), ["hr", "p:x"]);
        assert_eq!(texts("---"), ["hr"]);
        assert_eq!(texts("--"), ["p:--"]);
        assert_eq!(texts(""), Vec::<String>::new());
    }

    proptest::proptest! {
        /// `front_matter_len` agrees with pulldown-cmark's own metadata-block
        /// scanner on what the document starts with.
        #[test]
        fn front_matter_len_matches_pulldown(
            parts in proptest::collection::vec(
                proptest::sample::select(&[
                    "---", "+++", "...", "-", "+", ".", "\n", "\r\n", "\r", " ", "\t",
                    "x", "a: 1", "#",
                ][..]),
                0..16,
            )
        ) {
            let src = parts.concat();
            let opts = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
                | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
            let pulldown = match Parser::new_ext(&src, opts).into_offset_iter().next() {
                // pulldown-cmark also accepts it after blank lines; GitHub
                // (and Jekyll) only on the first line, like us.
                Some((Event::Start(Tag::MetadataBlock(_)), r)) if r.start == 0 => Some(r.end),
                _ => None,
            };
            let len = front_matter_len(&src);
            match pulldown {
                // pulldown's range stops before the closing line's ending.
                Some(end) => proptest::prop_assert!(
                    len >= end && matches!(&src[end..len], "" | "\n" | "\r" | "\r\n"),
                    "pulldown: ..{end}, ours: ..{len}"
                ),
                None => proptest::prop_assert_eq!(len, 0),
            }
        }
    }

    #[test]
    fn display_math_source_has_lf_line_endings() {
        for src in ["$$\r\na\r\nb\r\n$$\r\n", "$$\ra\rb\r$$", "$$\na\nb\n$$\n"] {
            let doc = parse(src);
            let [Block::Math(tex)] = &doc.blocks[..] else {
                panic!("{src:?}: {:?}", doc.blocks)
            };
            assert_eq!(&**tex, "a\nb", "{src:?}");
        }
    }

    /// Slugs of every heading, nested ones too, in document order.
    fn slugs(blocks: &[Block], out: &mut Vec<String>) {
        for b in blocks {
            match b {
                Block::Heading { slug, .. } => out.push(slug.clone()),
                Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => slugs(blocks, out),
                Block::List { items, .. } => {
                    for item in items {
                        slugs(&item.blocks, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn all_slugs(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        slugs(&parse(src).blocks, &mut out);
        out
    }

    #[test]
    fn repeated_headings_get_numbered_slugs() {
        // Issue #20: every repeat used to get the same slug, so `#setup-1`
        // led nowhere. The level doesn't matter.
        assert_eq!(
            all_slugs("# Setup\n\n## Setup\n\n### Setup\n\n#### setup\n"),
            ["setup", "setup-1", "setup-2", "setup-3"]
        );
        // A changelog repeats its section names per release.
        assert_eq!(
            all_slugs("## 1.1\n### Added\n### Fixed\n## 1.0\n### Added\n### Fixed\n"),
            ["11", "added", "fixed", "10", "added-1", "fixed-1"]
        );
        // Nested headings share the count with top-level ones.
        assert_eq!(
            all_slugs("# Setup\n\n> ## Setup\n\n- ### Setup\n\n[^n]: # Setup\n\nx[^n]\n"),
            ["setup", "setup-1", "setup-2", "setup-3"]
        );
    }

    #[test]
    fn numbered_slugs_never_collide_with_literal_ones() {
        // github-slugger: the counter skips suffixes already taken by a
        // heading that really says "Setup 1".
        assert_eq!(
            all_slugs("# Setup 1\n# Setup\n# Setup\n# Setup 1\n# Setup-2\n# Setup\n"),
            [
                "setup-1",
                "setup",
                "setup-2",
                "setup-1-1",
                "setup-2-1",
                "setup-3"
            ]
        );
        assert_eq!(
            all_slugs("# A\n# A-1\n# A\n# A\n"),
            ["a", "a-1", "a-2", "a-3"]
        );
    }

    #[test]
    fn empty_slugs_are_numbered_too() {
        // Headings without letters or digits slug to "", as on GitHub.
        assert_eq!(
            all_slugs("# ???\n## !\n#\n# -1\n"),
            ["", "-1", "-2", "-1-1"]
        );
    }

    /// `(text, link)` of each span, with the link written as in `links`.
    fn linked_spans(rt: &RichText) -> Vec<(&str, Option<String>)> {
        let all = links(rt);
        rt.spans
            .iter()
            .map(|s| {
                (
                    &rt.text[s.range.clone()],
                    s.link.map(|l| all[l as usize].clone()),
                )
            })
            .collect()
    }

    #[test]
    fn footnote_reference_inside_a_link_keeps_its_own_target() {
        // GFM (and pulldown-cmark) don't let a link contain a footnote
        // reference: the brackets stay text, and only the reference is a
        // link.
        let doc = parse("[see note[^1]](https://example.com)\n\n[^1]: x\n");
        let Block::Paragraph(p) = &doc.blocks[0] else {
            panic!("expected a paragraph")
        };
        assert_eq!(p.text, "[see note[1]](https://example.com)");
        assert_eq!(links(p), ["[^1]"]);

        // Should a parser ever emit one inside a link, the reference still
        // jumps to its footnote and the rest of the link text still goes to
        // the URL, styles and all.
        let link = Event::Start(Tag::Link {
            link_type: LinkType::Inline,
            dest_url: "https://example.com".into(),
            title: "".into(),
            id: "".into(),
        });
        let mut p = P {
            ev: vec![
                Event::Start(Tag::Strong),
                link,
                Event::Text("see ".into()),
                Event::FootnoteReference("1".into()),
                Event::Text(" more".into()),
                Event::End(TagEnd::Link),
                Event::Text(" after".into()),
                Event::End(TagEnd::Strong),
            ]
            .into_iter()
            .map(|e| (e, 0))
            .collect(),
            starts: Vec::new(),
            children: HashMap::new(),
            i: 0,
            slugs: HashMap::new(),
            syntax_highlight: true,
        };
        let (rt, _, _) = p.inlines(false, &mut Open::default());
        assert_eq!(
            linked_spans(&rt),
            [
                ("see ", Some("https://example.com".into())),
                ("[1]", Some("[^1]".into())),
                (" more", Some("https://example.com".into())),
                (" after", None),
            ]
        );
        let styles: Vec<u8> = rt.spans.iter().map(|s| s.style).collect();
        assert_eq!(styles, [BOLD | LINK, BOLD | LINK, BOLD | LINK, BOLD]);
    }

    #[test]
    fn br_tags_are_line_breaks() {
        let doc = parse("a<br>b<br/>c<br />d<BR >e<Br/ >f<br\n/>g<bR\t/>h<brx>i<br x>j</br>k");
        let Block::Paragraph(p) = &doc.blocks[0] else {
            panic!("expected a paragraph")
        };
        // `<Br/ >` isn't an HTML tag for CommonMark, so it stays text.
        assert_eq!(p.text, "a\nb\nc\nd\ne<Br/ >f\ng\nhijk");
    }

    #[test]
    fn parse_editor_plain_skips_code_highlighting() {
        let src = "line 1\nline 2\n\n```rust\nfn main() { let x = 1; }\n```\n";
        let full = parse_editor(src);
        let plain = parse_editor_plain(src);
        assert_eq!(plain.blocks.len(), full.blocks.len());
        assert_eq!(plain.blocks[0], full.blocks[0]);
        let Block::Code {
            lang,
            code,
            highlights,
        } = &plain.blocks[1]
        else {
            panic!("expected code block");
        };
        assert_eq!(lang, "rust");
        assert_eq!(code, "fn main() { let x = 1; }");
        assert!(highlights.is_empty());
    }

    #[test]
    fn image_promotion_does_not_drop_links_after_display_math() {
        // Trailing linked text next to an image after a display-math split
        // must stay a paragraph and keep its carried link.
        let doc = parse("[before $$x^2$$ ![alt](a.png) after](other.md)");
        assert_eq!(doc.blocks.len(), 3, "{:?}", doc.blocks);
        let Block::Paragraph(after) = &doc.blocks[2] else {
            panic!("expected trailing paragraph, got {:?}", doc.blocks[2]);
        };
        assert_eq!(after.text, "[alt] after");
        assert_eq!(after.links, [Link::Url("other.md".into())]);
    }

    #[test]
    fn invisible_inline_math_or_blank_code_does_not_suppress_standalone_image() {
        for src in ["![alt](logo.png) $\\relax$", "![alt](logo.png) ` `"] {
            let doc = parse(src);
            assert!(
                matches!(&doc.blocks[..], [Block::Images(imgs)] if imgs.len() == 1 && imgs[0].url == "logo.png"),
                "{src:?}: {:?}",
                doc.blocks
            );
        }
    }

    #[test]
    fn heading_trim_drops_unused_trailing_links() {
        let doc = parse("# Title [ ](https://example.com)");
        let Block::Heading { text, .. } = &doc.blocks[0] else {
            panic!("expected heading, got {:?}", doc.blocks);
        };
        assert_eq!(text.text, "Title");
        assert!(text.links.is_empty(), "orphaned links: {:?}", text.links);
    }
}

/// Editable byte ranges in one already recognized GFM table line. Keep padding
/// outside the editor, with a caret between spaces in an empty cell.
pub fn table_cells(line: &str) -> Vec<Range<usize>> {
    let body = line.strip_prefix('\u{feff}').unwrap_or(line);
    let bom = line.len() - body.len();
    let trimmed = body.trim();
    let mut start = bom + body.len() - body.trim_start().len();
    let end = start + trimmed.len();
    start += usize::from(trimmed.starts_with('|'));
    let mut cells = Vec::new();
    let mut push = |a: usize, z: usize| {
        let raw = &line[a..z];
        let value = raw.trim();
        let pad = if value.is_empty() {
            raw.chars().next().map_or(0, char::len_utf8)
        } else {
            raw.len() - raw.trim_start().len()
        };
        cells.push(a + pad..a + pad + value.len());
    };
    let mut escaped = false;
    for (i, byte) in line.bytes().enumerate().take(end).skip(start) {
        if byte == b'|' && !escaped {
            push(start, i);
            start = i + 1;
        }
        escaped = byte == b'\\' && !escaped;
    }
    if start < end {
        push(start, end);
    }
    cells
}

#[test]
fn table_cell_offsets_keep_escaped_pipes_and_utf8() {
    assert_eq!(table_cells("  | é |  |"), [4..6, 9..9]);
    assert_eq!(table_cells(r"a\|b|c\\|d"), [0..4, 5..8, 9..10]);
    assert_eq!(table_cells("||x||"), [1..1, 2..3, 4..4]);
    assert_eq!(table_cells("\u{feff}| A | B |"), [5..6, 9..10]);
}
