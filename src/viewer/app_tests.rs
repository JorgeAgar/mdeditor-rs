//! Viewer tests on GPUI's headless test platform (`gpui/test-support`):
//! actions, opening files, live reload, link clicks, and drawing every
//! example document. Windows are drawn whenever they're dirty at the end of
//! an update, so a panic while rendering fails the test.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AnyView, AppContext, AvailableSpace, Entity, TestAppContext, VisualContext, VisualTestContext,
    WeakEntity, point, size,
};

use super::*;
use crate::{graphics, render, test_util::TempDir};

fn fonts() -> Fonts {
    Fonts {
        ui: "Noto Sans".into(),
        mono: "Noto Sans Mono".into(),
    }
}

fn parsed(src: &str) -> FileResult {
    Ok((markdown::parse(src), None))
}

/// A window with a Viewer showing `loaded`.
fn open(loaded: Vec<Loaded>) -> (Entity<Viewer>, &'static mut VisualTestContext) {
    let cx = Box::leak(Box::new(TestAppContext::single()));
    let loaded = loaded
        .into_iter()
        .map(|(p, doc)| (normalize(&p), doc))
        .collect();
    cx.add_window_view(|window, cx| Viewer::new(loaded, fonts(), window, cx))
}

fn open_docs(names: &[&str]) -> (Entity<Viewer>, &'static mut VisualTestContext) {
    open(
        names
            .iter()
            .map(|n| (PathBuf::from(format!("/x/{n}")), parsed(&format!("# {n}"))))
            .collect(),
    )
}

fn titles(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        v.read(cx)
            .tabs
            .iter()
            .map(|t| t.title.to_string())
            .collect()
    })
}

fn active(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| v.read(cx).tabs.active().map(|t| t.title.to_string()))
}

fn active_text(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| format!("{:?}", v.read(cx).tabs.active().unwrap().doc.blocks))
}

fn scroll_top(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> (usize, f32) {
    cx.update(|_, cx| {
        let top = v.read(cx).active_list().unwrap().logical_scroll_top();
        (top.item_ix, f32::from(top.offset_in_item))
    })
}

/// The title the Viewer last set (the test window doesn't keep it).
fn window_title(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> String {
    cx.run_until_parked();
    cx.update(|_, cx| v.read(cx).window_title.to_string())
}

#[test]
fn duplicate_startup_paths_open_one_tab() {
    let (v, cx) = open_docs(&["a.md", "b.md", "a.md"]);
    assert_eq!(titles(&v, cx), ["a.md", "b.md"]);
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"));
}

#[test]
fn next_and_previous_tab_wrap_around() {
    let (v, cx) = open_docs(&["a.md", "b.md", "c.md"]);
    cx.dispatch_action(NextTab);
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"));
    cx.dispatch_action(NextTab);
    assert_eq!(active(&v, cx).as_deref(), Some("b.md"));
    cx.dispatch_action(PrevTab);
    cx.dispatch_action(PrevTab);
    assert_eq!(active(&v, cx).as_deref(), Some("c.md"));
    assert_eq!(window_title(&v, cx), "c.md — mdeditor");
}

#[test]
fn close_tab_activates_the_neighbor_then_closes_the_window() {
    let (v, cx) = open_docs(&["a.md", "b.md", "c.md"]);
    cx.dispatch_action(PrevTab); // b
    cx.dispatch_action(CloseTab);
    assert_eq!(titles(&v, cx), ["a.md", "c.md"]);
    assert_eq!(active(&v, cx).as_deref(), Some("c.md"), "right neighbor");
    cx.dispatch_action(CloseTab);
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"), "left neighbor");
    assert_eq!(window_title(&v, cx), "a.md — mdeditor");
    cx.dispatch_action(CloseTab);
    assert!(titles(&v, cx).is_empty());
    assert_eq!(window_title(&v, cx), "mdeditor");
    // Tab actions without tabs are no-ops.
    cx.dispatch_action(NextTab);
    cx.dispatch_action(PrevTab);
    cx.dispatch_action(Reload);
    cx.dispatch_action(ScrollDown);
    cx.dispatch_action(Bottom);
    assert_eq!(cx.windows().len(), 1);
    // Closing with no tabs closes the window.
    cx.dispatch_action(CloseTab);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[test]
fn open_paths_dedupes_skips_directories_and_shows_errors() {
    let dir = TempDir::new("open");
    std::fs::write(dir.join("a.md"), "# A\n").unwrap();
    std::fs::write(dir.join("b.md"), "# B\n").unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    let (v, cx) = open(vec![load(normalize(&dir.join("a.md")))]);
    v.update(cx, |v, cx| {
        v.open_paths(
            vec![
                dir.join("b.md"),
                dir.join("sub"),
                dir.join("sub/../a.md"),
                dir.join("./b.md"),
                dir.join("missing.md"),
            ],
            cx,
        )
    });
    assert_eq!(titles(&v, cx), ["a.md", "b.md", "missing.md"]);
    assert_eq!(active(&v, cx).as_deref(), Some("missing.md"));
    assert!(active_text(&v, cx).contains("Could not open file"));
    // Re-opening switches to the tab.
    v.update(cx, |v, cx| v.open_paths(vec![dir.join("a.md")], cx));
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"));
    assert_eq!(titles(&v, cx).len(), 3);
    // Only directories: nothing happens.
    v.update(cx, |v, cx| v.open_paths(vec![dir.to_path_buf()], cx));
    assert_eq!(titles(&v, cx).len(), 3);
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"));
}

#[test]
fn open_paths_activates_the_last_path_like_startup() {
    // Issue #30: open tabs were activated as they came up and new files
    // only after the loop, so `mdeditor new.md existing.md` ended on new.md.
    // A batch ends on its last (non-directory) path, as at startup.
    let dir = TempDir::new("open-order");
    for n in ["old.md", "a.md", "b.md"] {
        std::fs::write(dir.join(n), format!("# {n}\n")).unwrap();
    }
    std::fs::create_dir(dir.join("sub")).unwrap();
    let cases: &[(&[&str], &[&str], &str)] = &[
        (&["a.md", "old.md"], &["old.md", "a.md"], "old.md"),
        (&["old.md", "a.md"], &["old.md", "a.md"], "a.md"),
        (&["a.md", "b.md"], &["old.md", "a.md", "b.md"], "b.md"),
        (&["old.md", "old.md"], &["old.md"], "old.md"),
        (&["a.md", "old.md", "a.md"], &["old.md", "a.md"], "a.md"),
        (
            &["a.md", "b.md", "a.md"],
            &["old.md", "a.md", "b.md"],
            "a.md",
        ),
        (&["a.md", "old.md", "sub"], &["old.md", "a.md"], "old.md"),
        (&["old.md", "a.md", "sub"], &["old.md", "a.md"], "a.md"),
        (&["sub"], &["old.md"], "old.md"),
    ];
    for &(paths, tabs, last) in cases {
        let (v, cx) = open(vec![load(normalize(&dir.join("old.md")))]);
        let batch = paths.iter().map(|n| dir.join(n)).collect();
        v.update(cx, |v, cx| v.open_paths(batch, cx));
        assert_eq!(titles(&v, cx), tabs, "{paths:?}");
        assert_eq!(active(&v, cx).as_deref(), Some(last), "{paths:?}");
    }
}

#[test]
fn reload_action_rereads_the_active_tab() {
    let dir = TempDir::new("reload");
    let path = normalize(&dir.join("a.md"));
    std::fs::write(&path, "# Before\n").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    assert!(active_text(&v, cx).contains("Before"));
    std::fs::write(&path, "# After\n").unwrap();
    cx.dispatch_action(Reload);
    assert!(active_text(&v, cx).contains("After"));
    std::fs::remove_file(&path).unwrap();
    cx.dispatch_action(Reload);
    assert!(active_text(&v, cx).contains("Could not open file"));
}

fn set_mtime(path: &Path, secs: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn missing_file_warning_survives_other_notices() {
    let dir = TempDir::new("missing-notice");
    let path = dir.join("test.md");
    std::fs::write(&path, "hello").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    std::fs::remove_file(path).unwrap();
    v.update(cx, |v, cx| {
        v.tabs.active_mut().unwrap().warning = Some("Existing".into());
        v.poll_changes(cx);
        let tab = v.tabs.active_mut().unwrap();
        assert_eq!(tab.warning.take().unwrap().as_str(), "Existing");
        v.poll_changes(cx);
        assert!(v.tabs.active().unwrap().missing_notice);
    });
}

#[test]
fn unchanged_read_error_keeps_the_same_document() {
    let dir = TempDir::new("poll-error");
    let path = dir.join("directory.md");
    std::fs::create_dir(&path).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let id = with_tab(&v, cx, |t| t.doc_id);
    v.update(cx, |v, cx| v.poll_changes(cx));
    assert_eq!(with_tab(&v, cx, |t| t.doc_id), id);
    std::fs::remove_dir(&path).unwrap();
    v.update(cx, |v, cx| v.poll_changes(cx));
    std::fs::write(&path, "# New").unwrap();
    v.update(cx, |v, cx| v.poll_changes(cx));
    assert_ne!(with_tab(&v, cx, |t| t.doc_id), id);
}

#[test]
fn live_reload_polls_modification_times() {
    let dir = TempDir::new("live");
    let a = normalize(&dir.join("a.md"));
    let b = normalize(&dir.join("b.md"));
    std::fs::write(&a, "# A1\n").unwrap();
    std::fs::write(&b, "# B1\n").unwrap();
    set_mtime(&a, 1_000);
    set_mtime(&b, 1_000);
    let (v, cx) = open(vec![load(a.clone()), load(b.clone())]);
    let doc_of = |v: &Entity<Viewer>, cx: &mut VisualTestContext, ix: usize| {
        cx.update(|_, cx| format!("{:?}", v.read(cx).tabs.iter().nth(ix).unwrap().doc.blocks))
    };

    // Same mtime: not reloaded, even if the content changed.
    std::fs::write(&a, "# A2\n").unwrap();
    set_mtime(&a, 1_000);
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert!(doc_of(&v, cx, 0).contains("A1"));

    // New mtime: reloaded at the next poll, background tab included.
    set_mtime(&a, 2_000);
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(
        doc_of(&v, cx, 0).contains("A1"),
        "not before the 750 ms timer"
    );
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert!(doc_of(&v, cx, 0).contains("A2"));
    assert!(doc_of(&v, cx, 1).contains("B1"));

    // Deleted: the last content stays.
    std::fs::remove_file(&b).unwrap();
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert!(doc_of(&v, cx, 1).contains("B1"));
    assert!(cx.update(|_, cx| v.read(cx).tabs.iter().nth(1).unwrap().missing_notice));
    // Back again: reloaded even if the timestamp is unchanged.
    std::fs::write(&b, "# B2\n").unwrap();
    set_mtime(&b, 1_000);
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert!(doc_of(&v, cx, 1).contains("B2"));
    assert!(cx.update(|_, cx| !v.read(cx).tabs.iter().nth(1).unwrap().missing_notice));
}

fn long_doc() -> String {
    let mut s = String::from("# Top\n\n");
    for i in 0..60 {
        s += &format!(
            "## Section {i}\n\nSome text for paragraph {i}, long enough to wrap maybe.\n\n"
        );
    }
    s
}

#[test]
fn scroll_actions() {
    let (v, cx) = open(vec![(PathBuf::from("/x/long.md"), parsed(&long_doc()))]);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    cx.dispatch_action(ScrollDown);
    let one = scroll_top(&v, cx);
    assert!(one > (0, 0.), "{one:?}");
    cx.dispatch_action(PageDown);
    let page = scroll_top(&v, cx);
    assert!(page > one, "{page:?} vs {one:?}");
    cx.dispatch_action(ScrollUp);
    let back = scroll_top(&v, cx);
    assert!(back < page && back > (0, 0.), "{back:?}");
    cx.dispatch_action(PageUp);
    cx.dispatch_action(PageUp);
    assert_eq!(scroll_top(&v, cx), (0, 0.), "clamped at the top");
    cx.dispatch_action(Bottom);
    cx.run_until_parked();
    let bottom = scroll_top(&v, cx);
    assert!(bottom.0 > page.0, "{bottom:?}: the last row is revealed");
    cx.dispatch_action(Top);
    assert_eq!(scroll_top(&v, cx), (0, 0.));
}

/// The heading of the top row of the active tab.
fn top_heading(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let tab = v.read(cx).tabs.active().unwrap();
        let row = tab.list.logical_scroll_top().item_ix;
        match &tab.doc.blocks[tab.rows[row].block()] {
            markdown::Block::Heading { text, .. } => text.text.clone(),
            b => panic!("row {row} is not a heading: {b:?}"),
        }
    })
}

#[test]
fn reload_keeps_the_section_when_blocks_change_above_it() {
    // Issue #24: the old block index was reused, so a block inserted above
    // the viewport moved the reader to the block before.
    let dir = TempDir::new("reload-insert-above");
    let path = normalize(&dir.join("long.md"));
    std::fs::write(&path, long_doc()).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    with_tab(&v, cx, |tab| {
        tab.list.scroll_to(ListOffset {
            item_ix: 61,
            offset_in_item: px(7.),
        })
    });
    redraw(&v, cx);
    assert_eq!(top_heading(&v, cx), "Section 30");

    // A heading and a paragraph inserted at the top.
    let inserted = long_doc().replace("# Top\n\n", "# Top\n\n## New\n\nNew paragraph.\n\n");
    std::fs::write(&path, &inserted).unwrap();
    cx.dispatch_action(Reload);
    assert_eq!(scroll_top(&v, cx), (63, 7.));
    assert_eq!(top_heading(&v, cx), "Section 30");

    // Two sections deleted, and an edit after the viewport.
    let deleted = inserted
        .replace(
            "## Section 3\n\nSome text for paragraph 3, long enough to wrap maybe.\n\n",
            "",
        )
        .replace(
            "## Section 4\n\nSome text for paragraph 4, long enough to wrap maybe.\n\n",
            "",
        )
        .replace("paragraph 50,", "paragraph fifty,");
    std::fs::write(&path, &deleted).unwrap();
    cx.dispatch_action(Reload);
    assert_eq!(scroll_top(&v, cx), (59, 7.));
    assert_eq!(top_heading(&v, cx), "Section 30");
}

#[test]
fn anchors_scroll_to_headings() {
    let (v, cx) = open(vec![
        (PathBuf::from("/x/long.md"), parsed(&long_doc())),
        (PathBuf::from("/x/other.md"), parsed("# Other")),
    ]);
    cx.dispatch_action(PrevTab);
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "Section-10", cx));
    assert_eq!(scroll_top(&v, cx), (21, 0.));
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "no-such-heading", cx));
    assert_eq!(scroll_top(&v, cx), (21, 0.), "unknown anchors don't move");
    // In another (open) tab, by path. It doesn't switch tabs by itself.
    cx.dispatch_action(NextTab);
    v.update(cx, |v, cx| {
        v.scroll_to_anchor(Some(Path::new("/x/long.md")), "section-2", cx)
    });
    cx.dispatch_action(PrevTab);
    assert_eq!(scroll_top(&v, cx), (5, 0.));
    // A path that isn't open: nothing.
    v.update(cx, |v, cx| {
        v.scroll_to_anchor(Some(Path::new("/x/nope.md")), "section-10", cx)
    });
    assert_eq!(scroll_top(&v, cx), (5, 0.));
    assert_eq!(active(&v, cx).as_deref(), Some("long.md"));
    assert_eq!(titles(&v, cx), ["long.md", "other.md"]);
}

#[test]
fn clicking_links_opens_tabs_and_scrolls() {
    let dir = TempDir::new("links");
    let base = normalize(&dir);
    std::fs::write(
        base.join("index.md"),
        "# Index\n\n[next](b%20c.md#Part-2)\n",
    )
    .unwrap();
    let filler = "Filler paragraph.\n\n".repeat(80);
    std::fs::write(
        base.join("b c.md"),
        format!("# Part 1\n\n{filler}# Part 2\n\n{filler}"),
    )
    .unwrap();
    let (v, cx) = open(vec![load(base.join("index.md"))]);
    let weak = v.downgrade();
    cx.update(|_, cx| render::open_link(&weak, &base, "b%20c.md#Part-2", cx));
    assert_eq!(titles(&v, cx), ["index.md", "b c.md"]);
    assert_eq!(active(&v, cx).as_deref(), Some("b c.md"));
    assert_eq!(scroll_top(&v, cx), (81, 0.));
    // An anchor link scrolls the current tab.
    cx.update(|_, cx| render::open_link(&weak, &base, "#part-1", cx));
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    // Following the link again switches back to the open tab.
    cx.dispatch_action(PrevTab);
    cx.update(|_, cx| render::open_link(&weak, &base, "./b c.md", cx));
    assert_eq!(titles(&v, cx).len(), 2);
    assert_eq!(active(&v, cx).as_deref(), Some("b c.md"));
    // External links and other files go to the system, not to a tab.
    cx.update(|_, cx| {
        render::open_link(&weak, &base, "https://example.com/x.md", cx);
        render::open_link(&weak, &base, "image.png", cx);
    });
    assert_eq!(titles(&v, cx).len(), 2);
}

#[test]
fn anchors_land_on_the_row_of_nested_and_repeated_headings() {
    // Issues #20 and #21: headings inside lists, quotes and footnotes are
    // targets, each lands on the row of the item or quote child that
    // holds it, and repeats are reached by their numbered slugs.
    let dir = TempDir::new("nested-anchors");
    let base = normalize(&dir);
    let filler = "Filler paragraph.\n\n".repeat(80);
    let index = [
        "# Index\n\n",                                                 // row 0
        "## Setup\n\n",                                                // row 1
        "- one\n- ## Setup\n- three\n- four\n- ## In List\n- six\n\n", // rows 2..=7
        "> [!NOTE]\n> First\n>\n> Second\n>\n> ## In Quote\n\n",       // rows 8..=11
        "Note[^n].\n\n",                                               // row 12
        &filler,                                                       // rows 13..=92
        "[^n]: ### In Footnote\n\n",                                   // row 93
        &filler,
    ]
    .concat();
    std::fs::write(base.join("index.md"), index).unwrap();
    std::fs::write(base.join("other.md"), "[back](index.md#In-Quote)\n").unwrap();
    let (v, cx) = open(vec![
        load(base.join("index.md")),
        load(base.join("other.md")),
    ]);
    let weak = v.downgrade();
    let follow = |cx: &mut VisualTestContext, url: &str| {
        cx.update(|_, cx| render::open_link(&weak, &base, url, cx));
        cx.run_until_parked();
        scroll_top(&v, cx)
    };
    // From another file: switches to the open tab and finds the heading
    // the same way.
    assert_eq!(follow(cx, "index.md#In-Quote"), (11, 0.));
    assert_eq!(active(&v, cx).as_deref(), Some("index.md"));
    assert_eq!(follow(cx, "#setup"), (1, 0.));
    assert_eq!(follow(cx, "#setup-1"), (3, 0.));
    assert_eq!(follow(cx, "#in-list"), (6, 0.));
    assert_eq!(follow(cx, "#in-footnote"), (93, 0.));
    assert_eq!(
        follow(cx, "#setup-2"),
        (93, 0.),
        "unknown anchors don't move"
    );
    assert_eq!(follow(cx, "#"), (93, 0.), "a bare # doesn't move");
    assert_eq!(follow(cx, "other.md"), (0, 0.));
    assert_eq!(follow(cx, "index.md#in-list"), (6, 0.));
}

#[test]
fn clicking_footnote_references_scrolls_to_their_definitions() {
    // Issue #23: footnote references looked like links but did nothing.
    // They jump to their definition, even one inside a list item, and
    // never get confused with a heading of the same name.
    let filler = "Filler paragraph.\n\n".repeat(80);
    let src = [
        "# Why\n\n",                                // row 0
        "Refs[^why] and [^N] and [why](#why).\n\n", // row 1
        &filler,                                    // rows 2..=81
        "[^why]: Because.\n\n",                     // row 82
        &filler,                                    // rows 83..=162
        "- a\n- b\n- c\n\n  [^n]: In a list.\n\n",  // rows 163..=165
        &filler,
    ]
    .concat();
    let base = PathBuf::from("/x");
    let (v, cx) = open(vec![(base.join("f.md"), parsed(&src))]);
    let refs = cx.update(
        |_, cx| match &v.read(cx).tabs.active().unwrap().doc.blocks[1] {
            Block::Paragraph(p) => p.links.clone(),
            other => panic!("expected a paragraph, got {other:?}"),
        },
    );
    let weak = v.downgrade();
    let follow = |cx: &mut VisualTestContext, link: &markdown::Link| {
        cx.update(|_, cx| render::follow_link(&weak, &base, link, cx));
        cx.run_until_parked();
        scroll_top(&v, cx)
    };
    let [why, n, heading] = &refs[..] else {
        panic!("expected three links, got {refs:?}")
    };
    assert_eq!(follow(cx, why), (82, 0.));
    // The label's case doesn't matter, and the definition can be nested.
    assert_eq!(follow(cx, n), (165, 0.));
    // `#why` is the heading, not the footnote `[^why]`.
    assert_eq!(follow(cx, heading), (0, 0.));
    assert_eq!(follow(cx, why), (82, 0.));
    // A label without a definition doesn't move.
    let dangling = markdown::Link::Footnote("nope".into());
    assert_eq!(follow(cx, &dangling), (82, 0.));
}

/// Markdown that stresses rendering: multibyte text around styled spans
/// and links, links nested in lists/quotes/tables/footnotes (each needs its
/// own ElementId), code, images, math and diagrams.
const STRESS: &str = r#"# Ünïcödé *héading* with [a link](#x) and `cödé`

Paragraph with **bold _nested italic_** ~~strike~~, [link 1](a.md), [link 2](b.md#é),
emoji 📝 [🔗 link](https://example.com) and `inline` code, all on one line: ñ.

> [!WARNING]
> A callout with [a link](c.md) and **bold**.
>
> > Nested quote with [another](d.md).

> Plain first
>
> Plain second

| Header only |
|---|

1. First [one](e.md)
   - nested [two](f.md)
     - deeper [three](g.md)
2. Second
- [x] done [task](h.md)
- [ ] todo
- A table inside an item:

  | In | Item |
  |----|------|
  | [z](l.md) | 4 |

| Left | Center | Right |
|:-----|:------:|------:|
| [x](i.md) | **b** | `c` |
| ü | [y](j.md) | 3 |

Footnote ref[^1].

[^1]: The note, with [a link](k.md).

```rust
fn main() { println!("héllo {}", 1 + 2); } // comment
```

```
plain code block without a language
```

![missing image](nope.png) ![remote](https://example.com/x.png)

Inline ![img](x.png) image in text.

$$
\frac{a}{b} + \sum_{i=1}^n x_i
$$

$$
\notacommand{x}
$$

```mermaid
flowchart LR
  A --> B
```

```mermaid
not a diagram
```

---

###### Level six [link](l.md)
"#;

fn example_docs() -> Vec<(PathBuf, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut docs: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .map(|p| {
            let src = std::fs::read_to_string(&p).unwrap();
            (p, src)
        })
        .collect();
    docs.sort();
    docs.push((PathBuf::from("/x/stress.md"), STRESS.into()));
    docs.push((PathBuf::from("/x/empty.md"), String::new()));
    docs.push((PathBuf::from("/x/README.md"), long_doc()));
    docs
}

/// The rows of a document, as the Viewer's list renders them, with any theme.
struct DocRows {
    doc: Arc<Document>,
    rows: Arc<Rows>,
    rcx: RenderCx,
}

impl Render for DocRows {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(920.)).children((0..self.rows.len()).map(|ix| {
            render::render_row(&self.doc, &self.rows[ix], ix, &self.rcx, window, cx, None)
        }))
    }
}

/// The texts a frame drew, by selection key, with the chunks of a split
/// code block joined back together in order.
fn drawn_texts(hits: &render::Hits) -> Vec<(selection::Key, String)> {
    let mut drawn: Vec<_> = hits
        .borrow()
        .iter()
        .map(|h| (h.key.clone(), h.base, h.text.to_string()))
        .collect();
    drawn.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let mut out: Vec<(selection::Key, String)> = Vec::new();
    for (key, base, text) in drawn {
        match out.last_mut() {
            Some((k, t)) if *k == key => {
                assert_eq!(base, t.len(), "chunks of {key:?} must follow each other");
                t.push_str(&text);
            }
            _ => {
                assert_eq!(base, 0, "{key:?} must start at its beginning");
                out.push((key, text));
            }
        }
    }
    out
}

/// Every selectable text of `doc`, as copying sees it.
fn document_texts(doc: &Document) -> Vec<(selection::Key, String)> {
    selection::pieces(doc)
        .into_iter()
        .map(|p| (p.key, p.text.to_owned()))
        .collect()
}

/// Lays out and paints every block of every document with both themes (the
/// test window is always light). Every text is drawn under the key
/// copying gives it, so what's highlighted is what's copied.
#[test]
fn draws_every_document_in_both_themes() {
    let (v, cx) = open(vec![]);
    let weak = v.downgrade();
    for (path, src) in example_docs() {
        let doc = Arc::new(markdown::parse(&src));
        let doc_rows = Arc::new(Rows::from_document(&doc));
        // Dark draws everything selected, so every text is highlighted.
        for (theme, select) in [(Theme::light(), false), (Theme::dark(), true)] {
            let hits = render::Hits::default();
            let rcx = RenderCx {
                zoom: 1.,
                visual: false,
                grid: None,
                theme,
                ui_font: fonts().ui,
                mono_font: fonts().mono,
                base_dir: Arc::from(path.parent().unwrap()),
                viewer: weak.clone(),
                code_scroll: Default::default(),
                shown: Default::default(),
                selection: select
                    .then(|| selection::select_all(&doc))
                    .flatten()
                    .map(Rc::new),
                hits: hits.clone(),
                copied_code: None,
            };
            let rows = cx.new(|_| DocRows {
                doc: doc.clone(),
                rows: doc_rows.clone(),
                rcx,
            });
            // Twice: placeholders first, then the finished images.
            for _ in 0..2 {
                hits.borrow_mut().clear();
                cx.draw(
                    point(px(0.), px(0.)),
                    size(
                        AvailableSpace::Definite(px(920.)),
                        AvailableSpace::MinContent,
                    ),
                    |_, _| AnyView::from(rows.clone()),
                );
                cx.run_until_parked();
            }
            assert_eq!(drawn_texts(&hits), document_texts(&doc), "{path:?}");
        }
    }
    // The images were rendered and drawn: the math and diagram blocks of
    // the examples and the stress document, light and dark, plus the two
    // broken ones.
    let (math, mermaid) = cx.update(|_, cx| {
        (
            graphics::cache_stats(cx, graphics::Kind::Math),
            graphics::cache_stats(cx, graphics::Kind::Mermaid),
        )
    });
    assert!(math.0 >= 4 && math.1 == 2 && math.2 == 0, "math {math:?}");
    assert!(
        mermaid.0 >= 4 && mermaid.1 == 2 && mermaid.2 == 0,
        "mermaid {mermaid:?}"
    );
}

#[test]
fn standalone_remote_image_is_requested_by_the_viewer() {
    use gpui::http_client::{FakeHttpClient, Response};
    use std::sync::{Arc, Mutex};

    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let client = FakeHttpClient::create(move |request| {
        recorded.lock().unwrap().push(request.uri().to_string());
        async {
            Ok(Response::builder()
                .status(200)
                .body(include_bytes!("../../assets/icon.svg").as_slice().into())
                .unwrap())
        }
    });
    let cx = Box::leak(Box::new(TestAppContext::single()));
    cx.update(|cx| cx.set_http_client(client));
    let (_, cx) = cx.add_window_view(|window, cx| {
        Viewer::new(
            vec![(
                PathBuf::from("/docs/image.md"),
                parsed(
                    "![secure](https://example.com/a%20b.svg)\n\n![plain](http://example.com/a.svg)\n\n\
                     ![upper](HTTPS://example.com/upper.svg)",
                ),
            )],
            fonts(),
            window,
            cx,
        )
    });
    cx.run_until_parked();
    let mut requests = requests.lock().unwrap().clone();
    requests.sort();
    assert_eq!(
        requests,
        [
            "http://example.com/a.svg",
            "https://example.com/a%20b.svg",
            "https://example.com/upper.svg"
        ]
    );
}

/// A 20×20 SVG filled with `color`.
fn square_svg(color: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="{color}"/></svg>"#
    )
}

/// What GPUI's image cache holds for `path`: `None` if it isn't loaded (an
/// entry nothing asked for is only started here, so it's still `None`),
/// else the error or the center pixel (BGRA) and the image's id.
fn cached_image(cx: &mut VisualTestContext, path: &Path) -> Option<Result<([u8; 4], usize), ()>> {
    let resource = gpui::Resource::Path(Arc::from(path));
    let cached =
        cx.update(|window, cx| window.get_asset::<gpui::ImgResourceLoader>(&resource, cx))?;
    Some(cached.map_err(|_| ()).map(|image| {
        let size = image.size(0);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        let at = ((h / 2) * w + w / 2) * 4;
        let px = image.as_bytes(0).unwrap()[at..at + 4].try_into().unwrap();
        // Ids are unique: a new one means the image was decoded again.
        (px, image.id.0)
    }))
}

const RED: [u8; 4] = [0, 0, 255, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];

#[test]
fn reload_reads_local_images_again() {
    // Issue #31: GPUI caches images by path for the whole app, errors
    // included, so `Ctrl+R` kept showing a missing image's fallback after
    // the file was created, and the old pixels after it was replaced.
    let dir = TempDir::new("reload-image");
    let base = normalize(&dir);
    let doc = base.join("a.md");
    let image = base.join("image.svg");
    std::fs::write(&doc, "# Images\n\n![local](image.svg)\n").unwrap();
    let (_v, cx) = open(vec![load(doc.clone())]);
    cx.run_until_parked();
    assert_eq!(cached_image(cx, &image), Some(Err(())), "missing at first");

    // Created: the next reload shows it.
    std::fs::write(&image, square_svg("red")).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    let Some(Ok((px, _))) = cached_image(cx, &image) else {
        panic!("the viewer loads the new image");
    };
    assert_eq!(px, RED);

    // Replaced at the same path: the next reload shows the new pixels.
    std::fs::write(&image, square_svg("blue")).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert!(matches!(cached_image(cx, &image), Some(Ok((BLUE, _)))));

    // Images in quotes, lists and footnotes count too; so do images the
    // new version no longer shows.
    let nested = doc.parent().unwrap().join("nested.svg");
    std::fs::write(&nested, square_svg("red")).unwrap();
    std::fs::write(
        &doc,
        "> ![q](nested.svg)\n\n- item\n\n  ![l](image.svg)\n\nNote[^1].\n\n[^1]: ![f](nested.svg)\n",
    )
    .unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert!(matches!(cached_image(cx, &nested), Some(Ok((RED, _)))));
    std::fs::write(&nested, square_svg("blue")).unwrap();
    std::fs::write(&image, square_svg("red")).unwrap();
    std::fs::write(&doc, "# No images\n").unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    // Not drawn any more, so nothing loads them again.
    assert_eq!(cached_image(cx, &nested), None);
    assert_eq!(cached_image(cx, &image), None);
}

#[test]
fn live_reload_reads_only_changed_local_images_again() {
    // Reading every image again on each save would make them blink
    // while the document is edited: live reload keeps the ones whose file
    // didn't change since the document was loaded.
    let dir = TempDir::new("live-image");
    let base = normalize(&dir);
    let doc = base.join("a.md");
    let (same, changed, missing, removed, backdated) = (
        base.join("same.svg"),
        base.join("changed.svg"),
        base.join("missing.svg"),
        base.join("removed.svg"),
        base.join("backdated.svg"),
    );
    std::fs::write(&same, square_svg("red")).unwrap();
    std::fs::write(&changed, square_svg("red")).unwrap();
    std::fs::write(&removed, square_svg("red")).unwrap();
    std::fs::write(&backdated, square_svg("red")).unwrap();
    set_mtime(&same, 1_000);
    set_mtime(&changed, 1_000);
    set_mtime(&removed, 1_000);
    set_mtime(&backdated, 1_000);
    let src = "![s](same.svg) ![c](changed.svg) ![m](missing.svg) ![r](removed.svg) ![b](backdated.svg)\n";
    std::fs::write(&doc, src).unwrap();
    set_mtime(&doc, 1_000);
    let (_v, cx) = open(vec![load(doc.clone())]);
    cx.run_until_parked();
    let Some(Ok((RED, same_id))) = cached_image(cx, &same) else {
        panic!("loaded");
    };
    assert!(matches!(cached_image(cx, &changed), Some(Ok((RED, _)))));
    assert_eq!(cached_image(cx, &missing), Some(Err(())));
    assert!(matches!(cached_image(cx, &removed), Some(Ok((RED, _)))));
    assert!(matches!(cached_image(cx, &backdated), Some(Ok((RED, _)))));

    // Saved: `changed.svg` updated, `missing.svg` created, `removed.svg`
    // deleted, `backdated.svg` replaced with an older mtime; the document too.
    std::fs::write(&changed, square_svg("blue")).unwrap();
    std::fs::write(&missing, square_svg("blue")).unwrap();
    std::fs::remove_file(&removed).unwrap();
    std::fs::write(&backdated, square_svg("blue")).unwrap();
    set_mtime(&backdated, 500);
    std::fs::write(&doc, format!("{src}\nEdited.\n")).unwrap();
    set_mtime(&doc, 2_000);
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert_eq!(
        cached_image(cx, &same),
        Some(Ok((RED, same_id))),
        "unchanged: not decoded again"
    );
    assert!(matches!(cached_image(cx, &changed), Some(Ok((BLUE, _)))));
    assert!(matches!(cached_image(cx, &missing), Some(Ok((BLUE, _)))));
    assert_eq!(
        cached_image(cx, &removed),
        Some(Err(())),
        "deleted image must not keep stale pixels"
    );
    assert!(
        matches!(cached_image(cx, &backdated), Some(Ok((BLUE, _)))),
        "backdated replacement must be reloaded"
    );

    // `Ctrl+R` reads every image again, changed or not.
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    let Some(Ok((RED, id))) = cached_image(cx, &same) else {
        panic!("loaded");
    };
    assert_ne!(id, same_id);
}

/// Tab titles of the only window, which must hold a Viewer.
fn only_window_titles(cx: &TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let windows = cx.windows();
        assert_eq!(windows.len(), 1, "one viewer window");
        let view = windows[0].downcast::<Viewer>().unwrap().entity(cx).unwrap();
        let titles = view.read(cx).tabs.iter().map(|t| t.title.to_string());
        titles.collect()
    })
}

/// Issue #57: delivered paths skip directories whether the window is open or
/// has to be recreated, and the app comes to the front either way.
#[test]
fn delivered_paths_skip_directories_and_activate_the_app() {
    let dir = TempDir::new("deliver-dirs");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    let sub = dir.join("sub");
    std::fs::write(&a, "# A").unwrap();
    std::fs::write(&b, "# B").unwrap();
    std::fs::create_dir(&sub).unwrap();
    let cx = TestAppContext::single();
    let mut handle = cx.update(|cx| crate::open_viewer(Vec::new(), cx));
    let close = |handle: gpui::WindowHandle<Viewer>, cx: &TestAppContext| {
        cx.update(|cx| handle.update(cx, |_, w, _| w.remove_window()).unwrap());
        assert!(cx.update(|cx| cx.windows().is_empty()));
    };

    cx.update(|cx| crate::deliver_paths(&mut handle, vec![sub.clone(), a.clone()], cx));
    assert_eq!(
        only_window_titles(&cx),
        ["a.md"],
        "reused window skips dirs"
    );
    assert_eq!(cx.activations(), [true], "reusing activates the app");

    close(handle, &cx);
    cx.update(|cx| crate::deliver_paths(&mut handle, vec![sub.clone()], cx));
    assert!(
        only_window_titles(&cx).is_empty(),
        "only directories recreate an empty window, like a Dock reopen"
    );
    assert_eq!(
        cx.activations(),
        [true, true],
        "recreating activates the app"
    );

    close(handle, &cx);
    cx.update(|cx| crate::deliver_paths(&mut handle, vec![sub.clone(), b.clone()], cx));
    assert_eq!(
        only_window_titles(&cx),
        ["b.md"],
        "recreated window skips dirs"
    );

    // Dock reopen with the window open still brings the app forward.
    cx.update(|cx| crate::deliver_paths(&mut handle, vec![], cx));
    assert_eq!(only_window_titles(&cx), ["b.md"]);
    assert_eq!(cx.activations(), [true, true, true, true]);
}

/// Issue #57: with every window closed (macOS keeps running), File → Open…
/// still prompts, and its files reach the tracked window, so a later IPC or
/// Finder delivery reuses that window instead of opening a second one.
#[test]
fn open_without_a_window_prompts_and_feeds_the_tracked_window() {
    let dir = TempDir::new("open-no-window");
    let [a, b, c] = ["a.md", "b.md", "c.md"].map(|n| {
        let p = dir.join(n);
        std::fs::write(&p, format!("# {n}")).unwrap();
        normalize(&p)
    });
    let mut cx = TestAppContext::single();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    cx.update(|cx| {
        let handle = crate::open_viewer(Vec::new(), cx);
        crate::serve_paths(handle, tx.clone(), rx, cx);
        handle.update(cx, |_, w, _| w.remove_window()).unwrap();
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| cx.windows().is_empty()));

    // What the menu bar does: dispatch to the key window, or else the app.
    cx.update(|cx| cx.dispatch_action(&Open));
    cx.run_until_parked();
    assert_eq!(cx.pending_paths_prompts(), 1);
    // A Finder open while the dialog is up recreates the window...
    tx.unbounded_send(vec![b.clone()]).unwrap();
    cx.run_until_parked();
    assert_eq!(only_window_titles(&cx), ["b.md"]);
    // ...and the dialog's files then go into that same window.
    cx.simulate_paths_selection(|options| {
        assert!(options.files && !options.directories && options.multiple);
        assert_eq!(
            options.prompt.as_ref().map(|p| p.as_ref()),
            Some("Open Markdown")
        );
        assert_eq!(
            options.directory,
            std::env::current_dir().ok(),
            "starts in cwd"
        );
        Some(vec![a.clone()])
    });
    cx.run_until_parked();
    assert_eq!(only_window_titles(&cx), ["b.md", "a.md"]);
    assert_eq!(cx.activations(), [true, true]);

    // Now with the viewer open, Open still opens a single dialog starting in
    // the active tab's directory, and delivers through the same channel.
    cx.update(|cx| cx.dispatch_action(&Open));
    cx.run_until_parked();
    assert_eq!(cx.pending_paths_prompts(), 1, "exactly one dialog");
    cx.simulate_paths_selection(|options| {
        assert_eq!(options.directory.as_deref(), a.parent());
        Some(vec![c.clone()])
    });
    cx.run_until_parked();
    assert_eq!(cx.pending_paths_prompts(), 0);
    assert_eq!(only_window_titles(&cx), ["b.md", "a.md", "c.md"]);
    assert_eq!(cx.activations(), [true, true, true]);

    // Cancelling the dialog changes nothing.
    cx.update(|cx| cx.dispatch_action(&Open));
    cx.run_until_parked();
    cx.simulate_paths_selection(|_| None);
    cx.run_until_parked();
    assert_eq!(only_window_titles(&cx), ["b.md", "a.md", "c.md"]);

    // Closing the window while a dialog opened from it is still up still
    // recreates the window with the chosen file instead of dropping it.
    cx.update(|cx| cx.dispatch_action(&Open));
    cx.run_until_parked();
    cx.update(|cx| {
        cx.windows()[0]
            .update(cx, |_, w, _| w.remove_window())
            .unwrap();
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| cx.windows().is_empty()));
    cx.simulate_paths_selection(|_| Some(vec![a.clone()]));
    cx.run_until_parked();
    assert_eq!(only_window_titles(&cx), ["a.md"]);
}

#[test]
fn open_with_empty_or_folder_only_selection_does_not_open_window() {
    let dir = TempDir::new("open-empty-selection");
    let mut cx = TestAppContext::single();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    cx.update(|cx| {
        let handle = crate::open_viewer(Vec::new(), cx);
        crate::serve_paths(handle, tx, rx, cx);
        handle.update(cx, |_, w, _| w.remove_window()).unwrap();
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| cx.windows().is_empty()));

    for bad in [Vec::new(), vec![dir.to_path_buf()]] {
        cx.update(|cx| cx.dispatch_action(&Open));
        cx.run_until_parked();
        assert_eq!(cx.pending_paths_prompts(), 1);
        cx.simulate_paths_selection(move |_| Some(bad.clone()));
        cx.run_until_parked();
        assert!(
            cx.update(|cx| cx.windows().is_empty()),
            "empty/folder-only picker result must not open a window"
        );
    }
}

#[test]
fn open_dialog_directory_prefers_active_tab_then_last_opened_then_cwd() {
    let dir = TempDir::new("open-dialog-dir");
    let d1 = dir.join("one");
    let d2 = dir.join("two");
    std::fs::create_dir(&d1).unwrap();
    std::fs::create_dir(&d2).unwrap();
    let f1 = d1.join("a.md");
    let f2 = d2.join("b.md");
    std::fs::write(&f1, "# One\n").unwrap();
    std::fs::write(&f2, "# Two\n").unwrap();
    let d1 = normalize(&d1);
    let d2 = normalize(&d2);
    let cwd = std::env::current_dir().unwrap();

    let dialog_dir = |v: &Entity<Viewer>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| v.read(cx).open_dialog_directory())
    };

    // Empty window starts in the process working directory.
    let (v, cx) = open(vec![]);
    assert_eq!(dialog_dir(&v, cx), Some(cwd.clone()));

    // Opening files uses the active tab's parent directory.
    v.update(cx, |v, cx| v.open_paths(vec![f1.clone()], cx));
    assert_eq!(dialog_dir(&v, cx), Some(d1.clone()));
    v.update(cx, |v, cx| v.open_paths(vec![f2.clone()], cx));
    assert_eq!(dialog_dir(&v, cx), Some(d2.clone()));

    // Switching tabs changes the dialog directory to the active tab's parent.
    cx.dispatch_action(PrevTab);
    assert_eq!(dialog_dir(&v, cx), Some(d1.clone()));

    // Closing all tabs falls back to the last opened directory (d2).
    cx.dispatch_action(CloseTab);
    cx.dispatch_action(CloseTab);
    assert!(titles(&v, cx).is_empty());
    assert_eq!(dialog_dir(&v, cx), Some(d2.clone()));

    // Re-opening an already open tab updates last_open_dir too.
    v.update(cx, |v, cx| v.open_paths(vec![f1.clone(), f2.clone()], cx));
    v.update(cx, |v, cx| v.open_paths(vec![f1.clone()], cx));
    // Opening a path in a non-existent directory does not clobber last_open_dir.
    v.update(cx, |v, cx| {
        v.open_paths(vec![dir.join("missing/nope.md")], cx)
    });
    cx.dispatch_action(CloseTab);
    cx.dispatch_action(CloseTab);
    cx.dispatch_action(CloseTab);
    assert!(titles(&v, cx).is_empty());
    assert_eq!(dialog_dir(&v, cx), Some(d1.clone()));

    // Startup-loaded files also populate last_open_dir after their tab closes.
    let (v2, cx2) = open(vec![load(normalize(&f2))]);
    assert_eq!(dialog_dir(&v2, cx2), Some(d2.clone()));
    cx2.dispatch_action(CloseTab);
    assert_eq!(dialog_dir(&v2, cx2), Some(d2.clone()));

    // If the recorded directory disappears, fall back to cwd.
    std::fs::remove_dir_all(&d2).unwrap();
    assert_eq!(dialog_dir(&v2, cx2), Some(cwd));
}

#[test]
fn large_table_virtualizes_rows_and_jumps_to_bottom() {
    let mut md = String::from("# Big table\n\n| ID | Desc |\n|---:|:---|\n");
    for i in 1..=2_000 {
        md.push_str(&format!("| {i:05} | Row **{i}** `v-{i}` |\n"));
    }
    let (v, cx) = open(vec![(PathBuf::from("/x/big.md"), parsed(&md))]);
    cx.run_until_parked();
    // 1 heading + 1 table header + 2000 body rows.
    let count = cx.update(|_, cx| v.read(cx).active_list().unwrap().item_count());
    assert_eq!(count, 2_002);

    // Scrolling down advances smoothly into the table.
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    let after_page = scroll_top(&v, cx);
    assert!(after_page.0 > 0 && after_page.0 < 200, "{after_page:?}");

    // Bottom jumps all the way to the end of the 2000-row table even though
    // middle rows were never measured.
    cx.dispatch_action(Bottom);
    cx.run_until_parked();
    let bottom = scroll_top(&v, cx);
    assert!(
        bottom.0 > 1_900 && bottom.0 < count,
        "expected scroll top near the end of the table, got {bottom:?}"
    );

    // PageUp from the bottom steps smoothly upward without teleporting over
    // unmeasured rows.
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    let after_page_up = scroll_top(&v, cx);
    assert!(
        after_page_up.0 > 1_800 && after_page_up.0 < bottom.0,
        "expected PageUp from bottom to move up one page, got {after_page_up:?} from {bottom:?}"
    );

    // Top returns cleanly to the start.
    cx.dispatch_action(Top);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (0, 0.));

    // Bottom on an empty document stays at (0, 0.).
    let (empty_v, empty_cx) = open(vec![(PathBuf::from("/x/empty.md"), parsed(""))]);
    empty_cx.dispatch_action(Bottom);
    empty_cx.run_until_parked();
    assert_eq!(scroll_top(&empty_v, empty_cx), (0, 0.));
}

#[test]
fn wide_footnote_content_stays_in_the_column() {
    // Issue #53: the footnote body is a flex item without `min_w_0`, so a
    // long code line or an unbreakable word widened it past the column
    // instead of scrolling or wrapping inside it.
    let long = "x".repeat(400);
    for (case, body) in [
        ("code", format!("The note.\n\n    ```\n    {long}\n    ```")),
        ("url", format!("https://example.com/{long}")),
    ] {
        let md = format!("Ref[^1].\n\n[^1]: {body}\n");
        let (v, cx) = open(vec![(PathBuf::from("/x/footnote.md"), parsed(&md))]);
        let handle = cx.window_handle();
        cx.simulate_window_resize(handle, size(px(1200.), px(800.)));
        cx.run_until_parked();
        let row = cx.update(|_, cx| {
            let list = v.read(cx).active_list().unwrap();
            list.bounds_for_item(list.item_count() - 1).unwrap()
        });
        let body_bounds = cx.debug_bounds("footnote-body").expect("footnote drawn");
        // The column is at most CONTENT_MAX_WIDTH wide, with `px_8` padding.
        assert!(
            body_bounds.size.width <= px(render::CONTENT_MAX_WIDTH - 64.)
                && body_bounds.right() <= row.right(),
            "{case}: body {body_bounds:?} in row {row:?}"
        );
    }
}

#[test]
fn reload_keeps_heading_position_when_preceding_table_grows_or_shrinks() {
    let make = |rows: usize| {
        let mut s = String::from("| ID | Desc |\n|---:|:---|\n");
        for i in 1..=rows {
            s.push_str(&format!("| {i} | row {i} |\n"));
        }
        s.push_str("\n## After Table\n\n");
        for i in 0..40 {
            s.push_str(&format!("Trailing paragraph {i}.\n\n"));
        }
        s
    };
    let dir = TempDir::new("reload-table-grow");
    let path = normalize(&dir.join("table.md"));
    std::fs::write(&path, make(5)).unwrap();

    let (v, cx) = open(vec![load(path.clone())]);
    cx.run_until_parked();
    with_tab(&v, cx, |tab| {
        tab.list.scroll_to(ListOffset {
            item_ix: 6,
            offset_in_item: px(4.),
        })
    });
    redraw(&v, cx);
    assert_eq!(scroll_top(&v, cx), (6, 4.));

    // Table grows from 5 to 105 rows: reload keeps `## After Table` (now row 106).
    std::fs::write(&path, make(105)).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (106, 4.));

    // Table shrinks to 2 rows: reload keeps `## After Table` (now row 3).
    std::fs::write(&path, make(2)).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (3, 4.));
}

fn code_scroll_offset(v: &Entity<Viewer>, cx: &mut VisualTestContext, key: usize) -> Point<Pixels> {
    cx.update(|_, cx| {
        v.read(cx)
            .tabs
            .active()
            .unwrap()
            .code_scroll
            .borrow()
            .get(&key)
            .expect("shared code scroll handle created")
            .handle
            .offset()
    })
}

fn scroll_to_and_redraw(
    v: &Entity<Viewer>,
    cx: &mut VisualTestContext,
    item_ix: usize,
    offset_in_item: f32,
) {
    with_tab(v, cx, |tab| {
        tab.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(offset_in_item),
        });
    });
    redraw(v, cx);
}

#[test]
fn split_code_block_synchronizes_horizontal_scroll_across_chunks() {
    // 90 lines (> 64 -> 2 chunks): lines 1..=64 are very wide, lines 65..=90
    // are short. Both chunks must stay horizontally synchronized and the
    // shorter second chunk must not clamp away the horizontal scroll offset.
    let mut md = String::from("```rust\n");
    for i in 1..=64 {
        md.push_str(&format!("let line_{i:03} = \"{}\";\n", "x".repeat(220)));
    }
    for i in 65..=90 {
        md.push_str(&format!("let short_{i:03} = {i};\n"));
    }
    md.push_str("```\n");

    let (v, cx) = open(vec![(PathBuf::from("/x/wide-code.md"), parsed(&md))]);
    cx.run_until_parked();
    let count = cx.update(|_, cx| v.read(cx).active_list().unwrap().item_count());
    assert_eq!(count, 2, "90-line code block splits into 2 chunks");

    // Scroll vertically so the boundary between line 64 (chunk 0) and line 65
    // (chunk 1) is visible on screen at the same time.
    scroll_to_and_redraw(&v, cx, 0, 1050.);

    let (b0, b1) = cx.update(|_, cx| {
        let list = v.read(cx).active_list().unwrap();
        (
            list.bounds_for_item(0).unwrap(),
            list.bounds_for_item(1).unwrap(),
        )
    });
    let viewport = cx.update(|_, cx| v.read(cx).active_list().unwrap().viewport_bounds());
    assert!(
        b0.bottom() > viewport.top() && b0.bottom() < viewport.bottom(),
        "chunk 0 visible"
    );
    assert!(
        b1.top() >= viewport.top() && b1.top() < viewport.bottom(),
        "chunk 1 visible"
    );

    // Horizontal scroll gesture over chunk 0 (line 64).
    let pos_chunk0 = point(b0.center().x, b0.bottom() - px(10.));
    cx.simulate_event(ScrollWheelEvent {
        position: pos_chunk0,
        delta: ScrollDelta::Pixels(point(px(-150.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();

    assert_eq!(
        code_scroll_offset(&v, cx, 0).x,
        px(-150.),
        "chunk 1 (shorter lines) must not clamp away chunk 0's horizontal scroll"
    );

    // Horizontal scroll gesture over chunk 1 (line 65) updates the same handle.
    let pos_chunk1 = point(b1.center().x, b1.top() + px(10.));
    cx.simulate_event(ScrollWheelEvent {
        position: pos_chunk1,
        delta: ScrollDelta::Pixels(point(px(-80.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();

    assert_eq!(code_scroll_offset(&v, cx, 0).x, px(-230.));
}

#[test]
fn split_code_block_with_wide_emoji_does_not_clamp_on_second_chunk() {
    // Exact PR #16 regression + adversarial zero-width Unicode lines: first 64
    // lines have 100 emoji each; second chunk has 110 ASCII `x`, 60 tabs, and
    // 150 zero-width joiners (beating every static char/byte/non-ASCII/tab
    // heuristic). `SharedWidth` must still adopt chunk 0's actual shaped width
    // so scrolling -150px horizontally on chunk 0 is never clamped.
    let mut md = String::from("```text\n");
    let emoji_line = "😀".repeat(100);
    for _ in 1..=64 {
        md.push_str(&emoji_line);
        md.push('\n');
    }
    md.push_str(&"x".repeat(110));
    md.push('\n');
    md.push_str(&"\t".repeat(60));
    md.push('\n');
    md.push_str(&"\u{200d}".repeat(150));
    md.push('\n');
    for i in 68..=90 {
        md.push_str(&format!("line {i}\n"));
    }
    md.push_str("```\n");

    let (v, cx) = open(vec![(PathBuf::from("/x/emoji-code.md"), parsed(&md))]);
    cx.run_until_parked();
    scroll_to_and_redraw(&v, cx, 0, 1050.);

    let b0 = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(0)
            .unwrap()
    });
    cx.simulate_event(ScrollWheelEvent {
        position: point(b0.center().x, b0.bottom() - px(10.)),
        delta: ScrollDelta::Pixels(point(px(-150.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();

    assert_eq!(code_scroll_offset(&v, cx, 0).x, px(-150.));
}

#[test]
fn split_code_chunk_widens_when_a_later_chunk_grows_the_shared_width() {
    // Chunk 0's widest line is the zero-width-joiner line that every static
    // candidate picks, so the seed width is chunk 0's own width. Chunk 1's
    // emoji lines are wider and grow the shared width in the frame where
    // both chunks first appear, after chunk 0 was already laid out at the
    // seed. A horizontal scroll on chunk 0 must still reach chunk 1's width
    // on the first try: GPUI clamps the offset at the next prepaint, when
    // chunk 0 is laid out again with the grown shared width.
    const CODE: usize = 80;
    let mut md = String::new();
    for i in 0..CODE {
        md.push_str(&format!("Paragraph {i}\n\n"));
    }
    md.push_str("```text\n");
    md.push_str(&"\u{200d}".repeat(150));
    md.push('\n');
    for i in 1..64 {
        md.push_str(&format!("line {i}\n"));
    }
    for _ in 0..4 {
        md.push_str(&"😀".repeat(100));
        md.push('\n');
    }
    md.push_str("```\n");

    let (v, cx) = open(vec![(PathBuf::from("/x/grow-code.md"), parsed(&md))]);
    // The paragraphs keep the code block outside the viewport plus overdraw
    // until the jump below; the short window keeps chunk 1 out of it until
    // chunk 0 is scrolled near its end.
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(1200.), px(300.)));
    cx.run_until_parked();
    // Bring the chunk boundary on screen so both chunks are first laid out
    // in the same frame, chunk 0 first.
    scroll_to_and_redraw(&v, cx, CODE, 1200.);
    let b0 = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(CODE)
            .unwrap()
    });
    let wheel = |cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollWheelEvent {
            position: point(b0.center().x, b0.bottom() - px(10.)),
            delta: ScrollDelta::Pixels(point(px(-100_000.), px(0.))),
            ..Default::default()
        });
        cx.run_until_parked();
        code_scroll_offset(&v, cx, CODE).x
    };
    let first = wheel(cx);
    let second = wheel(cx);
    assert!(first < px(0.), "{first:?}");
    assert_eq!(first, second, "first scroll was clamped to a stale width");
}

#[test]
fn reload_keeps_shrunk_code_block_visible_instead_of_hiding_above_viewport() {
    let make = |lines: usize| {
        let mut s = String::from("```rust\n");
        for i in 0..lines {
            s.push_str(&format!("let line_{i} = {i};\n"));
        }
        s.push_str("```\n\n");
        for i in 0..40 {
            s.push_str(&format!("Paragraph {i} after the code block.\n\n"));
        }
        s
    };

    let dir = TempDir::new("reload-shrunk-code");
    let path = normalize(&dir.join("code.md"));
    std::fs::write(&path, make(150)).unwrap();

    let (v, cx) = open(vec![load(path.clone())]);
    cx.run_until_parked();

    // Scroll 500px inside the second chunk (item_ix = 1) of the 150-line block.
    scroll_to_and_redraw(&v, cx, 1, 500.);
    assert_eq!(scroll_top(&v, cx), (1, 500.));

    // Shrink the code block to 1 line and reload: offset_in_item must reset so
    // the shrunk block stays visible at the top of the viewport.
    std::fs::write(&path, make(1)).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();

    assert_eq!(scroll_top(&v, cx), (0, 0.));
    let (bounds, viewport) = cx.update(|_, cx| {
        let list = v.read(cx).active_list().unwrap();
        (list.bounds_for_item(0).unwrap(), list.viewport_bounds())
    });
    assert!(
        bounds.bottom() > viewport.top() && bounds.top() >= viewport.top(),
        "shrunk code block must stay visible in viewport: bounds={bounds:?}, viewport={viewport:?}"
    );
}

/// A 30 px tall list of five 20 px rows.
struct FixedRows(ListState);

impl Render for FixedRows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        list(self.0.clone(), |_, _, _| {
            div().h(px(20.)).w_full().into_any_element()
        })
        .w(px(100.))
        .h(px(30.))
    }
}

/// The GPUI fork's list (`layout_items`, fix 7 in `crates/gpui/MDVIEW.md`):
/// an offset at or past the end of the scroll-top item starts at its top.
#[test]
fn list_starts_at_the_top_of_an_item_shorter_than_the_offset() {
    let state = ListState::new(5, ListAlignment::Top, px(10.));
    let mut cx = TestAppContext::single();
    let (view, cx) = cx.add_window_view(|_, _| FixedRows(state.clone()));
    let mut draw = |offset: f32| {
        state.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(offset),
        });
        cx.draw(
            point(px(0.), px(0.)),
            size(
                AvailableSpace::Definite(px(100.)),
                AvailableSpace::Definite(px(30.)),
            ),
            |_, _| AnyView::from(view.clone()),
        );
        let top = state.logical_scroll_top();
        let row = state.bounds_for_item(1).unwrap();
        (
            top.item_ix,
            f32::from(top.offset_in_item),
            f32::from(row.top()),
        )
    };
    // Inside the item: kept, and the item is drawn that far up.
    assert_eq!(draw(15.), (1, 15., -15.));
    // At or past its end: the item's top.
    assert_eq!(draw(20.), (1, 0., 0.));
    assert_eq!(draw(500.), (1, 0., 0.));
}

/// Issue #34: a heading, a tall paragraph and many short ones.
fn tall_paragraph_doc(paragraph: &str) -> String {
    let mut s = format!("# Heading\n\n{paragraph}\n\n");
    for i in 0..40 {
        s.push_str(&format!("Short paragraph {i}.\n\n"));
    }
    s
}

/// The bounds of row `ix` and of the list's viewport, as last drawn.
fn row_and_viewport(
    v: &Entity<Viewer>,
    cx: &mut VisualTestContext,
    ix: usize,
) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
    cx.update(|_, cx| {
        let list = v.read(cx).active_list().unwrap();
        (list.bounds_for_item(ix).unwrap(), list.viewport_bounds())
    })
}

#[test]
fn reload_shows_a_shortened_paragraph_at_the_top_instead_of_above_it() {
    // Issue #34: scrolled 500 px into a tall paragraph, which is then cut
    // to one line. The row kept the 500 px offset, so the list drew the
    // paragraph (and the text after it) above the viewport.
    let tall = "Long paragraph text that wraps over many lines. ".repeat(80);
    let dir = TempDir::new("reload-shortened-paragraph");
    let path = normalize(&dir.join("tall.md"));
    std::fs::write(&path, tall_paragraph_doc(&tall)).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    cx.run_until_parked();
    with_tab(&v, cx, |tab| {
        tab.list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(500.),
        })
    });
    redraw(&v, cx);
    assert_eq!(scroll_top(&v, cx), (1, 500.));
    let (tall_row, _) = row_and_viewport(&v, cx, 1);
    assert!(tall_row.size.height > px(1000.), "{tall_row:?}");

    // A typo fixed: the paragraph keeps its height, and the reader their place.
    let fixed = tall.replacen("Long", "Lung", 1);
    std::fs::write(&path, tall_paragraph_doc(&fixed)).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (1, 500.));

    // Cut to one line: it's shown at the top of the viewport.
    std::fs::write(&path, tall_paragraph_doc("Now one short line.")).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (1, 0.));
    let (row, viewport) = row_and_viewport(&v, cx, 1);
    assert!(
        row.size.height < px(100.) && row.top() == viewport.top(),
        "the shortened paragraph is at the top: row={row:?}, viewport={viewport:?}"
    );
}

#[test]
fn tall_window_page_up_returns_to_top_and_protects_after_jump() {
    // 1. Long paragraph document in a 1500px-tall window: PageDown (1420px)
    // followed by PageUp must return all the way to the top (0, 0.).
    let mut md = String::from("# Start\n\n");
    for i in 0..200 {
        md.push_str(&format!(
            "## Heading {i}\n\nParagraph {i} with enough text for a tall document.\n\n"
        ));
    }
    let (v, cx) = open(vec![(PathBuf::from("/x/tall.md"), parsed(&md))]);
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(920.), px(1500.)));
    cx.run_until_parked();

    assert_eq!(scroll_top(&v, cx), (0, 0.));
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    let down = scroll_top(&v, cx);
    assert!(
        down.0 > 10,
        "expected PageDown to advance well down: {down:?}"
    );
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    assert_eq!(
        scroll_top(&v, cx),
        (0, 0.),
        "PageUp after normal PageDown in a 1500px window must return to the top"
    );

    // 2. After jumping to Bottom or an anchor in the same 1500px window, PageUp
    // moves in steps no larger than the measured leading overdraw instead of
    // teleporting over unmeasured rows back toward row 0.
    cx.dispatch_action(Bottom);
    cx.run_until_parked();
    let bottom = scroll_top(&v, cx);
    assert!(bottom.0 > 350, "{bottom:?}");
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    let after_bottom_page_up = scroll_top(&v, cx);
    assert!(
        after_bottom_page_up.0 > 300 && after_bottom_page_up.0 < bottom.0,
        "PageUp after Bottom must not teleport over unmeasured rows: {after_bottom_page_up:?} from {bottom:?}"
    );

    // Anchor jump to a deep heading -> PageUp also stays local.
    cx.dispatch_action(Top);
    cx.run_until_parked();
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "heading-150", cx));
    cx.run_until_parked();
    let anchor = scroll_top(&v, cx);
    assert_eq!(anchor.0, 301);
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    let after_anchor_page_up = scroll_top(&v, cx);
    assert!(
        after_anchor_page_up.0 > 250 && after_anchor_page_up.0 < anchor.0,
        "PageUp after anchor jump must not teleport over unmeasured rows: {after_anchor_page_up:?}"
    );
    // The steps still add up to a full page: PageDown lands back on the anchor.
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    assert_eq!(
        scroll_top(&v, cx),
        anchor,
        "PageUp after an anchor jump must still move a full page"
    );
    // A second round trip keeps the symmetry (no leftover steps).
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), after_anchor_page_up);
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), anchor);

    // Returning to Top restores full-page PageUp symmetry.
    cx.dispatch_action(Top);
    cx.run_until_parked();
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (0, 0.));

    // 3. After a width resize while scrolled down, GPUI invalidates cached
    // heights; PageUp must clamp so it doesn't teleport over invalidated rows.
    for _ in 0..4 {
        cx.dispatch_action(PageDown);
        cx.run_until_parked();
    }
    let before_resize = scroll_top(&v, cx);
    assert!(before_resize.0 > 50, "{before_resize:?}");
    cx.simulate_window_resize(handle, size(px(800.), px(1500.)));
    cx.run_until_parked();
    cx.dispatch_action(PageUp);
    cx.run_until_parked();
    let after_resize_page_up = scroll_top(&v, cx);
    assert!(
        after_resize_page_up.0 > 20 && after_resize_page_up.0 < before_resize.0,
        "PageUp after width resize must not teleport to top: {after_resize_page_up:?} from {before_resize:?}"
    );
}

#[test]
fn empty_last_code_chunk_is_one_line_tall() {
    // A trailing blank line in a 65-line block becomes an empty last chunk.
    // It must keep one line's height, like a chunk with one short line.
    let height = |last_line: &str| {
        let mut md = String::from("```text\n");
        for i in 0..64 {
            md.push_str(&format!("line {i}\n"));
        }
        md.push_str(last_line);
        md.push_str("\n```\n\nAfter\n");
        let (v, cx) = open(vec![(PathBuf::from("/x/chunk.md"), parsed(&md))]);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = v.read(cx).tabs.active().unwrap();
            assert!(matches!(
                tab.rows[1],
                crate::rows::Row::CodeChunk { last: true, .. }
            ));
            tab.list.bounds_for_item(1).unwrap().size.height
        })
    };
    assert_eq!(height(""), height("x"));
}

#[test]
fn vertical_wheel_over_code_scrolls_the_page_not_the_code() {
    // Lines wide enough to overflow, in a block long enough to be split.
    let mut md = String::from("```rust\n");
    for i in 0..100 {
        md.push_str(&format!("let line_{i} = \"{}\";\n", "x".repeat(200)));
    }
    md.push_str("```\n\nAfter\n");
    let (v, cx) = open(vec![(PathBuf::from("/x/wide-code.md"), parsed(&md))]);
    cx.run_until_parked();
    let b0 = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(0)
            .unwrap()
    });

    // Mouse wheel down over the code: the page scrolls, the code doesn't.
    cx.simulate_event(ScrollWheelEvent {
        position: point(b0.center().x, b0.top() + px(100.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(code_scroll_offset(&v, cx, 0).x, px(0.));
    assert_eq!(scroll_top(&v, cx), (0, 120.));

    // A horizontal wheel (or Shift+wheel, which the platform turns into
    // one) still scrolls the code sideways.
    cx.simulate_event(ScrollWheelEvent {
        position: point(b0.center().x, b0.top() + px(100.)),
        delta: ScrollDelta::Pixels(point(px(-80.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(code_scroll_offset(&v, cx, 0).x, px(-80.));
    assert_eq!(scroll_top(&v, cx), (0, 120.));
}

/// 200 headed paragraphs, tall enough to scroll a long way.
fn tall_md() -> String {
    let mut md = String::new();
    for i in 0..200 {
        md.push_str(&format!(
            "## Heading {i}\n\nParagraph {i} with some text.\n\n"
        ));
    }
    md
}

/// A window showing `tall_md`.
fn tall_doc() -> (Entity<Viewer>, &'static mut VisualTestContext) {
    let (v, cx) = open(vec![(PathBuf::from("/x/tall.md"), parsed(&tall_md()))]);
    cx.run_until_parked();
    (v, cx)
}

fn motion_active(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| v.read(cx).tabs.active().unwrap().motion.is_active())
}

/// Draws frames in real time until the glide or fling ends.
fn settle(v: &Entity<Viewer>, cx: &mut VisualTestContext) {
    for _ in 0..300 {
        if !motion_active(v, cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(8));
        redraw(v, cx);
    }
    panic!("scroll motion never stopped");
}

fn wheel_lines(cx: &mut VisualTestContext, lines: f32) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(300.), px(300.)),
        delta: ScrollDelta::Lines(point(0., lines)),
        ..Default::default()
    });
}

fn touchpad(cx: &mut VisualTestContext, dy: f32, touch_phase: TouchPhase) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(300.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        touch_phase,
        ..Default::default()
    });
}

/// Scroll position in pixels from the top (all rows above are measured).
fn scrolled_px(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> f32 {
    cx.update(|_, cx| v.read(cx).tabs.active().unwrap().extent().0)
}

#[test]
fn wheel_steps_glide_to_their_distance() {
    let (v, cx) = tall_doc();
    // A normal three-line notch moves 96 px over several frames.
    wheel_lines(cx, -3.);
    assert!(motion_active(&v, cx));
    settle(&v, cx);
    assert!((scrolled_px(&v, cx) - 96.).abs() < 0.01);
    // Two quick notches add up.
    wheel_lines(cx, -3.);
    wheel_lines(cx, -3.);
    settle(&v, cx);
    assert!((scrolled_px(&v, cx) - 288.).abs() < 0.01);
    // Back up past the top stops there.
    wheel_lines(cx, 30.);
    settle(&v, cx);
    assert_eq!(scroll_top(&v, cx), (0, 0.));
}

#[test]
fn touchpad_follows_the_fingers_then_flings() {
    let (v, cx) = tall_doc();
    for _ in 0..6 {
        touchpad(cx, -30., TouchPhase::Moved);
        std::thread::sleep(Duration::from_millis(10));
    }
    let moved = scrolled_px(&v, cx);
    assert!((moved - 180.).abs() < 0.01, "{moved}");
    assert!(!motion_active(&v, cx));
    touchpad(cx, 0., TouchPhase::Ended);
    if cfg!(target_os = "macos") {
        assert!(!motion_active(&v, cx), "macOS flings by itself");
        return;
    }
    assert!(motion_active(&v, cx));
    settle(&v, cx);
    assert!(
        scrolled_px(&v, cx) > moved + 200.,
        "{}",
        scrolled_px(&v, cx)
    );
    // A click stops a fling.
    for _ in 0..6 {
        touchpad(cx, -30., TouchPhase::Moved);
        std::thread::sleep(Duration::from_millis(10));
    }
    touchpad(cx, 0., TouchPhase::Ended);
    cx.simulate_mouse_down(
        point(px(300.), px(300.)),
        MouseButton::Left,
        Default::default(),
    );
    assert!(!motion_active(&v, cx));
    // So does a key.
    for _ in 0..6 {
        touchpad(cx, -30., TouchPhase::Moved);
        std::thread::sleep(Duration::from_millis(10));
    }
    touchpad(cx, 0., TouchPhase::Ended);
    cx.dispatch_action(ScrollDown);
    assert!(!motion_active(&v, cx));
}

/// The window size and the scrollbar thumb now.
fn thumb_now(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> (f32, f32, Thumb) {
    let (w, h) = cx.update(|window, _| {
        let s = window.viewport_size();
        (f32::from(s.width), f32::from(s.height))
    });
    let thumb = cx.update(|_, cx| {
        let tab = v.read(cx).tabs.active().unwrap();
        let (top, content, _) = tab.extent();
        let track = h - TAB_BAR_HEIGHT;
        scroll::thumb(top, content, track, track).unwrap()
    });
    (w, h, thumb)
}

fn dragged_thumb(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> Option<Thumb> {
    cx.update(|_, cx| v.read(cx).thumb_drag.map(|d| d.thumb))
}

#[test]
fn dragging_the_scrollbar_thumb_scrolls_the_document() {
    let (v, cx) = tall_doc();
    // Let the second frame size the scrollbar from measured rows.
    redraw(&v, cx);
    let (w, h, thumb) = thumb_now(&v, cx);
    let track = h - TAB_BAR_HEIGHT;
    assert_eq!(thumb.top, 0.);
    let x = px(w - 5.);
    let grab_y = TAB_BAR_HEIGHT + thumb.len / 2.;
    cx.simulate_mouse_down(point(x, px(grab_y)), MouseButton::Left, Default::default());
    assert_eq!(dragged_thumb(&v, cx), Some(thumb));
    let content = cx.update(|_, cx| v.read(cx).thumb_drag.unwrap().content);
    // The thumb follows the mouse 1:1, and the document follows the thumb.
    cx.simulate_mouse_move(
        point(x, px(grab_y + 100.)),
        MouseButton::Left,
        Default::default(),
    );
    let moved = dragged_thumb(&v, cx).unwrap();
    assert!((moved.top - 100.).abs() < 1e-3, "{moved:?}");
    let want = scroll::position_for_thumb(100., thumb.len, content, track, track);
    // Rows measured after the jump refine the estimate a little.
    let got = scrolled_px(&v, cx);
    assert!((got - want).abs() < 0.01 * want, "{got} vs {want}");
    // A right button release doesn't end the drag.
    cx.simulate_mouse_up(point(x, px(grab_y)), MouseButton::Right, Default::default());
    assert!(dragged_thumb(&v, cx).is_some());
    // Past the bottom of the window: the thumb stops at the end of the track,
    // and the document at its end.
    cx.simulate_mouse_move(
        point(x, px(h + 100.)),
        MouseButton::Left,
        Default::default(),
    );
    cx.run_until_parked();
    assert_eq!(dragged_thumb(&v, cx).unwrap().top, track - thumb.len);
    let (ix, _) = scroll_top(&v, cx);
    assert!(ix > 370, "{ix}");
    cx.simulate_mouse_up(point(x, px(h)), MouseButton::Left, Default::default());
    assert!(dragged_thumb(&v, cx).is_none());
    // Back to the top.
    let (_, _, thumb) = thumb_now(&v, cx);
    let on_thumb = point(x, px(TAB_BAR_HEIGHT + thumb.top + thumb.len / 2.));
    cx.simulate_mouse_down(on_thumb, MouseButton::Left, Default::default());
    // Grabbed at its middle, the thumb moves with the mouse, without a jump.
    cx.simulate_mouse_move(
        on_thumb - point(px(0.), px(50.)),
        MouseButton::Left,
        Default::default(),
    );
    assert!((dragged_thumb(&v, cx).unwrap().top - (thumb.top - 50.)).abs() < 1e-3);
    cx.simulate_mouse_move(point(x, px(-500.)), MouseButton::Left, Default::default());
    assert_eq!(dragged_thumb(&v, cx).unwrap().top, 0.);
    cx.simulate_mouse_up(point(x, px(0.)), MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    // A move without the button (released where we didn't see it) ends a drag.
    let (_, _, thumb) = thumb_now(&v, cx);
    let top_thumb = point(x, px(TAB_BAR_HEIGHT + thumb.top + thumb.len / 2.));
    cx.simulate_mouse_down(top_thumb, MouseButton::Left, Default::default());
    assert!(dragged_thumb(&v, cx).is_some());
    cx.simulate_mouse_move(point(x, px(300.)), None, Default::default());
    assert!(dragged_thumb(&v, cx).is_none());
}

#[test]
fn clicking_the_scrollbar_track_glides_a_page() {
    let (v, cx) = tall_doc();
    redraw(&v, cx);
    let (w, h, thumb) = thumb_now(&v, cx);
    let x = px(w - 5.);
    let page = h - 80.;
    // Just below the thumb: a page down.
    let below = TAB_BAR_HEIGHT + thumb.top + thumb.len + 2.;
    cx.simulate_mouse_down(point(x, px(below)), MouseButton::Left, Default::default());
    assert!(dragged_thumb(&v, cx).is_none());
    assert!(
        motion_active(&v, cx),
        "the click must not stop its own glide"
    );
    settle(&v, cx);
    assert!(
        (scrolled_px(&v, cx) - page).abs() < 0.5,
        "{}",
        scrolled_px(&v, cx)
    );
    // Below a thumb that has moved down: another page down.
    let (_, _, thumb) = thumb_now(&v, cx);
    assert!(thumb.top > 4.);
    let below = TAB_BAR_HEIGHT + thumb.top + thumb.len + 2.;
    cx.simulate_mouse_down(point(x, px(below)), MouseButton::Left, Default::default());
    settle(&v, cx);
    let two = scrolled_px(&v, cx);
    assert!((two - 2. * page).abs() < 0.5, "{two}");
    // Just above the thumb: a page back up.
    let (_, _, thumb) = thumb_now(&v, cx);
    let above = TAB_BAR_HEIGHT + thumb.top - 2.;
    cx.simulate_mouse_down(point(x, px(above)), MouseButton::Left, Default::default());
    settle(&v, cx);
    assert!(
        (scrolled_px(&v, cx) - page).abs() < 0.5,
        "{}",
        scrolled_px(&v, cx)
    );
}

#[test]
fn short_documents_have_no_scrollbar() {
    let (v, cx) = open_docs(&["a.md"]);
    cx.run_until_parked();
    let (w, _) = cx.update(|window, _| {
        let s = window.viewport_size();
        (f32::from(s.width), f32::from(s.height))
    });
    cx.simulate_mouse_down(
        point(px(w - 5.), px(TAB_BAR_HEIGHT + 5.)),
        MouseButton::Left,
        Default::default(),
    );
    assert!(cx.update(|_, cx| v.read(cx).thumb_drag.is_none()));
    assert!(!motion_active(&v, cx));
}

#[test]
fn a_thumb_drag_ends_when_its_tab_is_switched() {
    let md = tall_md();
    let (v, cx) = open(vec![
        (PathBuf::from("/x/a.md"), parsed(&md)),
        (PathBuf::from("/x/b.md"), parsed(&md)),
    ]);
    cx.run_until_parked();
    redraw(&v, cx);
    let (w, _, thumb) = thumb_now(&v, cx);
    let x = px(w - 5.);
    let grab = point(x, px(TAB_BAR_HEIGHT + thumb.len / 2.));
    cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
    assert!(dragged_thumb(&v, cx).is_some());
    cx.dispatch_action(PrevTab);
    assert_eq!(active(&v, cx).as_deref(), Some("a.md"));
    cx.simulate_mouse_move(point(x, px(400.)), MouseButton::Left, Default::default());
    assert!(dragged_thumb(&v, cx).is_none());
    assert_eq!(scroll_top(&v, cx), (0, 0.), "the other tab didn't move");
}

/// Runs `f` on the active tab, with no frame drawn in between.
fn with_tab<R>(v: &Entity<Viewer>, cx: &mut VisualTestContext, f: impl FnOnce(&mut Tab) -> R) -> R {
    cx.update(|_, cx| v.update(cx, |v, _| f(v.tabs.active_mut().unwrap())))
}

fn buffer_text(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> String {
    with_tab(v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone())
}

fn redraw(v: &Entity<Viewer>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();
}

fn viewport_height(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| f32::from(window.viewport_size().height)) - TAB_BAR_HEIGHT
}

fn at(t0: Instant, ms: u64) -> Instant {
    t0 + Duration::from_millis(ms)
}

#[test]
fn motion_stops_at_the_top_and_bottom() {
    let (v, cx) = tall_doc();
    let t0 = Instant::now();
    // Upward at the top: done.
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(-100., t0);
        tab.advance_motion(at(t0, 16))
    });
    assert!(!going);
    assert!(!motion_active(&v, cx));
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    // At the bottom: downward is done, upward goes on.
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let bottom = scroll_top(&v, cx);
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(100., t0);
        tab.advance_motion(at(t0, 16))
    });
    assert!(!going);
    assert_eq!(scroll_top(&v, cx), bottom);
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(-100., t0);
        tab.advance_motion(at(t0, 16))
    });
    assert!(going);
    // 50 px short of the bottom: downward goes on.
    redraw(&v, cx);
    with_tab(&v, cx, |tab| tab.motion.stop());
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(10., t0);
        tab.advance_motion(at(t0, 16))
    });
    assert!(going);
}

#[test]
fn motion_moves_at_most_a_measured_step_per_frame() {
    let (v, cx) = tall_doc();
    let t0 = Instant::now();
    for dir in [1., -1.] {
        with_tab(&v, cx, |tab| tab.scroll_to_estimate(8000., 60.));
        redraw(&v, cx);
        let before = scrolled_px(&v, cx);
        let going = with_tab(&v, cx, |tab| {
            tab.motion.wheel(2000. * dir, t0);
            // The glide is over, but only MEASURED_STEP goes: the rest waits
            // for the next frame to measure the rows it will cross.
            tab.advance_motion(at(t0, 200))
        });
        assert!(going);
        let moved = scrolled_px(&v, cx) - before;
        assert!((moved - MEASURED_STEP * dir).abs() < 1., "{moved}");
        with_tab(&v, cx, |tab| tab.motion.stop());
    }
}

#[test]
fn touchpad_scrolls_within_measured_rows() {
    let (v, cx) = tall_doc();
    // Several big deltas before a frame add up to no more than the
    // measured rows below the viewport.
    let measured_end = with_tab(&v, cx, |tab| {
        let all = measured(&tab.list, usize::MAX).height;
        let vh = f32::from(tab.list.viewport_bounds().size.height);
        for _ in 0..3 {
            tab.scroll_measured(700.);
        }
        all - vh
    });
    assert!(measured_end > 700., "{measured_end}");
    assert!((scrolled_px(&v, cx) - measured_end).abs() < 0.01);
    let (ix, _) = scroll_top(&v, cx);
    assert!(ix < 100, "jumped to row {ix} of 400");
    // A big delta within the measured rows goes all the way.
    redraw(&v, cx);
    with_tab(&v, cx, |tab| tab.scroll_measured(-700.));
    assert!((scrolled_px(&v, cx) - (measured_end - 700.)).abs() < 0.01);
    // Right after a reset (reload, resize) nothing has a height: ignored.
    let before = scroll_top(&v, cx);
    with_tab(&v, cx, |tab| {
        tab.list.reset(tab.list.item_count());
        tab.list.scroll_to(ListOffset {
            item_ix: before.0,
            offset_in_item: px(before.1),
        });
        tab.scroll_measured(-300.);
    });
    assert_eq!(scroll_top(&v, cx), before);
}

#[test]
fn a_sideways_swipe_keeps_a_key_scroll_rest() {
    let (v, cx) = tall_doc();
    // Handled with no frame in between, which would take the next step.
    let wheel = |v: &Entity<Viewer>, cx: &mut VisualTestContext, delta, touch_phase| {
        cx.update(|_, cx| {
            v.update(cx, |v, cx| {
                v.tabs.active_mut().unwrap().scroll_rest = -500.;
                v.wheel(
                    &ScrollWheelEvent {
                        position: point(px(300.), px(300.)),
                        delta: ScrollDelta::Pixels(delta),
                        touch_phase,
                        ..Default::default()
                    },
                    cx,
                );
                v.tabs.active().unwrap().scroll_rest
            })
        })
    };
    // Sideways over a code block, the start or a slow end of a touch.
    assert_eq!(
        wheel(&v, cx, point(px(-40.), px(0.)), TouchPhase::Moved),
        -500.
    );
    assert_eq!(
        wheel(&v, cx, point(px(0.), px(0.)), TouchPhase::Started),
        -500.
    );
    assert_eq!(
        wheel(&v, cx, point(px(0.), px(0.)), TouchPhase::Ended),
        -500.
    );
    // A vertical one drops it.
    assert_eq!(
        wheel(&v, cx, point(px(0.), px(-10.)), TouchPhase::Moved),
        0.
    );
}

#[test]
fn a_thumb_drag_does_not_come_back_with_its_tab() {
    let md = tall_md();
    let (v, cx) = open(vec![
        (PathBuf::from("/x/a.md"), parsed(&md)),
        (PathBuf::from("/x/b.md"), parsed(&md)),
    ]);
    redraw(&v, cx);
    let (w, _, thumb) = thumb_now(&v, cx);
    let x = px(w - 5.);
    cx.simulate_mouse_down(
        point(x, px(TAB_BAR_HEIGHT + thumb.len / 2.)),
        MouseButton::Left,
        Default::default(),
    );
    assert!(dragged_thumb(&v, cx).is_some());
    cx.dispatch_action(PrevTab);
    cx.dispatch_action(NextTab);
    redraw(&v, cx);
    assert!(dragged_thumb(&v, cx).is_none());
}

#[test]
fn a_sideways_swipe_keeps_a_wheel_glide() {
    let (v, cx) = tall_doc();
    wheel_lines(cx, -3.);
    assert!(motion_active(&v, cx));
    touchpad_x(cx, -40.);
    assert!(motion_active(&v, cx), "the glide goes on");
    settle(&v, cx);
    assert!(
        (scrolled_px(&v, cx) - 96.).abs() < 0.01,
        "{}",
        scrolled_px(&v, cx)
    );
}

fn touchpad_x(cx: &mut VisualTestContext, dx: f32) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(300.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
        ..Default::default()
    });
}

/// A wheel event handled with no frame drawn first.
fn wheel_now(v: &Entity<Viewer>, cx: &mut VisualTestContext, lines: f32) {
    cx.update(|_, cx| {
        v.update(cx, |v, cx| {
            v.wheel(
                &ScrollWheelEvent {
                    position: point(px(300.), px(300.)),
                    delta: ScrollDelta::Lines(point(0., lines)),
                    ..Default::default()
                },
                cx,
            )
        })
    });
}

#[test]
fn a_step_back_from_an_edge_is_not_absorbed() {
    let (v, cx) = tall_doc();
    with_tab(&v, cx, |tab| tab.scroll_measured(24.));
    redraw(&v, cx);
    // One line (32 px) up aims 8 px past the top; one frame later the glide
    // is still on its way...
    wheel_now(&v, cx, 1.);
    // Measure from the event, excluding time spent scheduling the test.
    let going = with_tab(&v, cx, |tab| {
        tab.advance_motion(tab.motion.glide_start() + Duration::from_millis(16))
    });
    assert!(going);
    let mid = scrolled_px(&v, cx);
    assert!(mid > 0. && mid < 24., "{mid}");
    // ...and one line down ends a line below the top, as on main (the up
    // step clamps at the top), not back at 24 px.
    wheel_now(&v, cx, -1.);
    settle(&v, cx);
    assert!(
        (scrolled_px(&v, cx) - 32.).abs() < 0.01,
        "{}",
        scrolled_px(&v, cx)
    );
}

#[test]
fn a_wheel_step_covers_a_fraction_left_at_the_bottom() {
    let (v, cx) = tall_doc();
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let vh = viewport_height(cx);
    let gap = |v: &Entity<Viewer>, cx: &mut VisualTestContext| {
        with_tab(v, cx, |tab| {
            let (above, content, _) = tab.extent();
            content - above - vh
        })
    };
    assert!(gap(&v, cx).abs() < 0.01);
    with_tab(&v, cx, |tab| tab.scroll_measured(-0.25));
    redraw(&v, cx);
    assert!((gap(&v, cx) - 0.25).abs() < 0.01);
    wheel_lines(cx, -1.);
    settle(&v, cx);
    assert!(gap(&v, cx).abs() < 0.01, "{}", gap(&v, cx));
}

/// What the frames since the last call drew for the document's one math or
/// diagram block, without repeats: its image (with its height), placeholder
/// or error.
fn drawn_graphic() -> Vec<graphics::Drawn> {
    let mut drawn = graphics::take_drawn();
    drawn.dedup();
    drawn
}

/// The height of the document's last row.
fn last_row_height(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> f32 {
    cx.update(|_, cx| {
        let list = v.read(cx).active_list().unwrap();
        f32::from(
            list.bounds_for_item(list.item_count() - 1)
                .unwrap()
                .size
                .height,
        )
    })
}

/// Saves `src` and reloads the active tab, drawing one frame but not letting
/// the background renders run.
fn edit_and_draw(v: &Entity<Viewer>, cx: &mut VisualTestContext, path: &Path, src: &str) {
    std::fs::write(path, src).unwrap();
    with_tab(v, cx, |t| {
        t.replace(load(t.path.clone()).1);
    });
    cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
}

fn image_height(drawn: &[graphics::Drawn], what: &str) -> f32 {
    match drawn {
        [graphics::Drawn::Image(h)] => *h,
        _ => panic!("{what}: {drawn:?}"),
    }
}

/// Issue #2: while an edited formula or diagram renders again, its block
/// keeps the previous image, at its size, instead of flashing a placeholder,
/// wherever it's nested. A broken edit shows the error.
#[test]
fn an_edited_graphic_keeps_its_previous_image_while_it_renders() {
    use graphics::Drawn::{Error, Image, Placeholder};
    let math = |f: &str| format!("$$\n{f}\n$$\n");
    // Puts a block where it's tested: at the top level or nested.
    type Wrap = fn(&str) -> String;
    let cases: &[(&str, Wrap)] = &[
        ("top level", |b| b.to_string()),
        ("quote", |b| b.lines().map(|l| format!("> {l}\n")).collect()),
        ("list", |b| {
            let indented: String = b.lines().map(|l| format!("  {l}\n")).collect();
            format!("- item\n\n{indented}")
        }),
        ("footnote", |b| {
            let indented: String = b.lines().map(|l| format!("    {l}\n")).collect();
            format!("Text[^n]\n\n[^n]: Note\n\n{indented}")
        }),
    ];
    for (name, wrap) in cases {
        let doc = |block: String| format!("# Doc\n\n{}", wrap(&block));
        let dir = TempDir::new("graphic-edit");
        let path = normalize(&dir).join("a.md");
        std::fs::write(&path, doc(math("x"))).unwrap();
        graphics::take_drawn();
        let (v, cx) = open(vec![load(path.clone())]);

        // First render: a placeholder until the image is ready.
        let drawn = drawn_graphic();
        assert!(
            matches!(drawn[..], [Placeholder, Image(_)]),
            "{name}: {drawn:?}"
        );
        let small = image_height(&drawn[1..], name);
        let row = last_row_height(&v, cx);

        // Edited: the old image, at its old size, until the new one is ready.
        edit_and_draw(&v, cx, &path, &doc(math(r"\frac{a}{b}")));
        assert_eq!(drawn_graphic(), [Image(small)], "{name}");
        assert_eq!(last_row_height(&v, cx), row, "{name}: the page moved");
        cx.run_until_parked();
        let tall = image_height(&drawn_graphic(), name);
        assert!(tall > small + 5., "{name}: {tall} vs {small}");

        // Broken: the error once it's known, not the stale image.
        edit_and_draw(&v, cx, &path, &doc(math(r"\frac{a}")));
        assert_eq!(drawn_graphic(), [Image(tall)], "{name}");
        cx.run_until_parked();
        assert_eq!(drawn_graphic(), [Error], "{name}");

        // Fixed: there's no previous image left after the error.
        edit_and_draw(&v, cx, &path, &doc(math("y")));
        assert_eq!(drawn_graphic(), [Placeholder], "{name}");
        cx.run_until_parked();
        image_height(&drawn_graphic(), name);
    }
}

#[test]
fn an_edited_diagram_keeps_its_previous_image_while_it_renders() {
    use graphics::Drawn::{Image, Placeholder};
    let dir = TempDir::new("diagram-edit");
    let path = normalize(&dir).join("a.md");
    let diagram = |src: &str| format!("# Doc\n\n```mermaid\n{src}\n```\n");
    std::fs::write(&path, diagram("graph TD; A-->B")).unwrap();
    graphics::take_drawn();
    let (v, cx) = open(vec![load(path.clone())]);
    let drawn = drawn_graphic();
    assert!(matches!(drawn[..], [Placeholder, Image(_)]), "{drawn:?}");
    let before = image_height(&drawn[1..], "first");
    let row = last_row_height(&v, cx);

    edit_and_draw(&v, cx, &path, &diagram("graph TD; A-->B-->C"));
    assert_eq!(drawn_graphic(), [Image(before)]);
    assert_eq!(last_row_height(&v, cx), row, "the page moved");
    cx.run_until_parked();
    let after = image_height(&drawn_graphic(), "edited");
    assert!(after > before, "{after} vs {before}");
}

#[test]
fn deleting_one_graphic_and_appending_another_shows_a_placeholder_for_the_new_one() {
    use graphics::Drawn::{Image, Placeholder};
    let dir = TempDir::new("graphic-insert");
    let path = normalize(&dir).join("a.md");
    std::fs::write(&path, "# Doc\n\n$$\nx\n$$\n\n$$\n\\frac{a}{b}\n$$\n").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);

    // Delete the first formula and append a new one in the same save:
    // the surviving second formula keeps its cached image, and the new
    // formula starts with a placeholder instead of borrowing the other's image.
    graphics::take_drawn();
    edit_and_draw(
        &v,
        cx,
        &path,
        "# Doc\n\n$$\n\\frac{a}{b}\n$$\n\n$$\n\\sum_i x_i\n$$\n",
    );
    let pending = graphics::take_drawn();
    assert!(
        matches!(pending[..], [Image(_), Placeholder]),
        "expected [Image, Placeholder], got {pending:?}"
    );
    cx.run_until_parked();
    let ready = graphics::take_drawn();
    assert!(
        ready.len() >= 2 && matches!(ready[ready.len() - 2..], [Image(_), Image(_)]),
        "expected both ready, got {ready:?}"
    );
}

/// Live-reloading an edited formula again and again: one previous image per
/// block, the cache stays within its budget (evicted images get their
/// textures dropped), and closing the tab lets go of its previous images.
#[test]
fn live_reloading_edits_stays_within_the_cache_budget() {
    let dir = TempDir::new("graphic-budget");
    let path = normalize(&dir).join("a.md");
    let doc = |i: u32| format!("# Doc\n\n$$\nx_{{{i}}}\n$$\n");
    std::fs::write(&path, doc(0)).unwrap();
    set_mtime(&path, 1_000);
    let (v, cx) = open(vec![load(path.clone())]);
    let one = cx.update(|_, cx| graphics::cache_bytes(cx));
    assert!(one > 0);
    // Room for about three of them.
    let budget = one * 3 + one / 2;
    cx.update(|_, cx| graphics::set_cache_budget(cx, budget));
    let shown = with_tab(&v, cx, |t| t.shown.clone());

    for i in 1..=12 {
        std::fs::write(&path, doc(i)).unwrap();
        set_mtime(&path, 1_000 + u64::from(i));
        graphics::take_drawn();
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        let drawn = drawn_graphic();
        assert!(
            !drawn.is_empty() && drawn.iter().all(|d| matches!(d, graphics::Drawn::Image(_))),
            "{i}: {drawn:?}"
        );
        let bytes = cx.update(|_, cx| graphics::cache_bytes(cx));
        assert!(bytes <= budget, "{i}: {bytes} > {budget}");
        assert_eq!(graphics::shown_len(&shown.borrow()), 1, "{i}");
    }
    let (ready, _, _) = cx.update(|_, cx| graphics::cache_stats(cx, graphics::Kind::Math));
    assert!(ready <= 3, "{ready} images cached");

    let weak = Rc::downgrade(&shown);
    drop(shown);
    cx.dispatch_action(CloseTab);
    cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "the closed tab's previous images");
}

#[test]
fn scroll_to_reveal_item_on_exact_row_boundary_keeps_target_visible() {
    // 10 items of 50 px each inside a 100 px viewport: revealing item 2 sets
    // goal_top = 150 - 100 = 50 px (exact boundary between item 0 and item 1).
    // With Bias::Right this normalizes to (item 1, 0 px) instead of (item 0,
    // 50 px), which the stale-offset clamp would rewind to (item 0, 0 px) and
    // clip item 2.
    struct FixedList(ListState);
    impl Render for FixedList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(200.)).h(px(100.)).child(
                list(self.0.clone(), |_, _, _| {
                    div().h(px(50.)).into_any_element()
                })
                .size_full(),
            )
        }
    }

    let mut cx = TestAppContext::single();
    let state = ListState::new(10, ListAlignment::Top, px(200.));
    let (view, cx) = cx.add_window_view(|_, _| FixedList(state.clone()));
    cx.run_until_parked();

    state.scroll_to_reveal_item(2);
    cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();

    let top = state.logical_scroll_top();
    assert_eq!(top.item_ix, 1, "expected item 1 at exact boundary: {top:?}");
    assert_eq!(top.offset_in_item, px(0.), "{top:?}");
    let b2 = state.bounds_for_item(2).expect("item 2 visible");
    assert!(
        b2.bottom() <= state.viewport_bounds().bottom() + px(0.5),
        "item 2 clipped: {b2:?} vs {:?}",
        state.viewport_bounds()
    );
}

#[test]
fn a_step_back_is_not_absorbed_by_a_carried_rest() {
    let (v, cx) = tall_doc();
    for _ in 0..3 {
        with_tab(&v, cx, |tab| tab.scroll_measured(400.));
        redraw(&v, cx);
    }
    assert!((scrolled_px(&v, cx) - 1200.).abs() < 0.01);
    // 2000 px up: the glide is over by the next frame, which only moves
    // a measured step and carries the rest.
    let t0 = Instant::now();
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(-2000., t0);
        tab.advance_motion(at(t0, 200))
    });
    assert!(going);
    assert!((scrolled_px(&v, cx) - (1200. - MEASURED_STEP)).abs() < 0.01);
    // Three lines down before the next frame: the carry past the top is
    // dropped first, so this ends three lines below the top.
    wheel_now(&v, cx, -3.);
    settle(&v, cx);
    assert!(
        (scrolled_px(&v, cx) - 96.).abs() < 0.01,
        "{}",
        scrolled_px(&v, cx)
    );
}

/// A touchpad delta handled with no frame drawn first.
fn touch_now(v: &Entity<Viewer>, cx: &mut VisualTestContext, dy: f32) {
    cx.update(|_, cx| v.update(cx, |v, cx| v.wheel(&touch_event(dy), cx)));
}

/// Pixels between two scroll positions, through measured rows only: the
/// rows in between must all be measured, or a scroll skipped some.
fn measured_distance(
    v: &Entity<Viewer>,
    cx: &mut VisualTestContext,
    from: (usize, f32),
    to: (usize, f32),
) -> f32 {
    with_tab(v, cx, |tab| {
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        let (lo, hi) = (measured(&tab.list, a.0), measured(&tab.list, b.0));
        assert_eq!(
            hi.measured - lo.measured,
            b.0 - a.0,
            "unmeasured rows between {a:?} and {b:?}"
        );
        let d = hi.height + b.1 - lo.height - a.1;
        if from <= to { d } else { -d }
    })
}

#[test]
fn touchpad_does_not_cross_the_unmeasured_rows_left_by_bottom() {
    let (v, cx) = tall_doc();
    // Rows 0..~30 are measured; Bottom measures the last ~30 and leaves a
    // gap of 0 px rows in between.
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let bottom = scroll_top(&v, cx);
    assert!(bottom.0 > 370, "{bottom:?}");
    // One big swipe up: it stops at the gap instead of jumping over it to
    // the rows measured at the top.
    touch_now(&v, cx, 3000.);
    let up = scroll_top(&v, cx);
    assert!(
        up.0 > 330 && up < bottom,
        "jumped from {bottom:?} to {up:?}"
    );
    assert!(measured_distance(&v, cx, bottom, up) < -LIST_OVERDRAW + 40.);
    // Going on, frame by frame, it moves through every row.
    redraw(&v, cx);
    touch_now(&v, cx, 3000.);
    let more = scroll_top(&v, cx);
    assert!(more < up);
    assert!(measured_distance(&v, cx, up, more) < 0.);
    // The same down from the top, toward the rows Bottom measured.
    cx.dispatch_action(Top);
    redraw(&v, cx);
    touch_now(&v, cx, -3000.);
    let down = scroll_top(&v, cx);
    assert!(down.0 > 0 && down.0 < 60, "jumped to {down:?}");
    measured_distance(&v, cx, (0, 0.), down);
}

fn touch_event(dy: f32) -> ScrollWheelEvent {
    ScrollWheelEvent {
        position: point(px(300.), px(300.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    }
}

/// Runs `f` on the Viewer and returns the scroll top after it, with no
/// frame drawn in between (an event can come before the next frame).
fn in_one_update(
    v: &Entity<Viewer>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut Viewer, &mut Context<Viewer>),
) -> (usize, f32) {
    cx.update(|_, cx| {
        v.update(cx, |v, cx| {
            f(v, cx);
            let top = v.active_list().unwrap().logical_scroll_top();
            (top.item_ix, f32::from(top.offset_in_item))
        })
    })
}

#[test]
fn touchpad_waits_for_the_rows_after_a_jump() {
    let (v, cx) = tall_doc();
    // Rows 0..~30 are measured, but not the ones around the anchor yet.
    let top = in_one_update(&v, cx, |v, cx| {
        v.scroll_to_anchor(None, "heading-150", cx);
        v.wheel(&touch_event(100.), cx);
        v.wheel(&touch_event(-100.), cx);
    });
    assert_eq!(top, (300, 0.), "scrolled before the layout");
    // Once laid out, it scrolls from there.
    with_tab(&v, cx, |tab| assert!(!tab.unmeasured()));
    let anchor = scroll_top(&v, cx);
    assert_eq!(anchor, (300, 0.));
    touch_now(&v, cx, 100.);
    let up = scroll_top(&v, cx);
    assert!(
        (measured_distance(&v, cx, anchor, up) + 100.).abs() < 0.01,
        "{up:?}"
    );
    // The same after a scrollbar jump.
    let mut jumped = (0, 0.);
    let top = in_one_update(&v, cx, |v, cx| {
        let tab = v.tabs.active_mut().unwrap();
        tab.scroll_to_estimate(12_000., 60.);
        let t = tab.list.logical_scroll_top();
        jumped = (t.item_ix, f32::from(t.offset_in_item));
        v.wheel(&touch_event(100.), cx);
        v.wheel(&touch_event(-100.), cx);
    });
    assert!(jumped.0 > 100, "{jumped:?}");
    assert_eq!(top, jumped);
}

#[test]
fn motion_waits_for_the_rows_after_a_jump() {
    let (v, cx) = tall_doc();
    let t0 = Instant::now();
    let top = in_one_update(&v, cx, |v, cx| {
        v.scroll_to_anchor(None, "heading-150", cx);
        let tab = v.tabs.active_mut().unwrap();
        tab.motion.wheel(-2000., t0);
        assert!(tab.advance_motion(at(t0, 200)), "kept for the layout");
    });
    assert_eq!(top, (300, 0.));
    // Laid out: it goes on from the anchor, through measured rows.
    let anchor = scroll_top(&v, cx);
    assert_eq!(anchor, (300, 0.));
    with_tab(&v, cx, |tab| tab.motion.stop());
    let going = with_tab(&v, cx, |tab| {
        tab.motion.wheel(-2000., t0);
        tab.advance_motion(at(t0, 200))
    });
    assert!(going);
    let up = scroll_top(&v, cx);
    assert!(
        (measured_distance(&v, cx, anchor, up) + MEASURED_STEP).abs() < 0.01,
        "{up:?}"
    );
}

#[test]
fn a_wheel_glide_after_bottom_moves_through_every_row() {
    let (v, cx) = tall_doc();
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let bottom = scroll_top(&v, cx);
    // 150 lines up: 4800 px, over several frames.
    wheel_lines(cx, 150.);
    settle(&v, cx);
    let up = scroll_top(&v, cx);
    let d = measured_distance(&v, cx, bottom, up);
    assert!((d + 4800.).abs() < 0.5, "{d}");
}

/// The PageUp/PageDown distance in this window.
fn page(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, cx| v.read(cx).page(window))
}

#[test]
fn key_scrolls_wait_for_the_rows_after_a_reload() {
    let (v, cx) = tall_doc();
    let page = page(&v, cx);
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "heading-100", cx));
    redraw(&v, cx);
    let anchor = scroll_top(&v, cx);
    assert_eq!(anchor, (200, 0.));
    // A reload forgets every height; Down before the next frame used to
    // jump to the end of the document, PageUp to its top.
    for dy in [60., -60., page, -page] {
        let top = in_one_update(&v, cx, |v, cx| {
            v.tabs.active_mut().unwrap().replace(parsed(&tall_md()));
            v.scroll(dy, cx);
        });
        assert_eq!(top, anchor, "{dy}: scrolled over rows with no height");
        cx.run_until_parked();
        let now = scroll_top(&v, cx);
        let moved = measured_distance(&v, cx, anchor, now);
        assert!((moved - dy).abs() < 0.01, "{dy}: {moved}");
        // Back to the anchor for the next one.
        v.update(cx, |v, cx| v.scroll_to_anchor(None, "heading-100", cx));
        redraw(&v, cx);
    }
}

#[test]
fn key_scrolls_wait_for_the_rows_after_a_jump() {
    let (v, cx) = tall_doc();
    // To rows no frame has laid out yet.
    for (dy, anchor, row) in [(60., "heading-150", 300), (-60., "heading-120", 240)] {
        let top = in_one_update(&v, cx, |v, cx| {
            v.scroll_to_anchor(None, anchor, cx);
            v.scroll(dy, cx);
        });
        assert_eq!(top, (row, 0.), "{dy}: scrolled over rows with no height");
        cx.run_until_parked();
        let now = scroll_top(&v, cx);
        let moved = measured_distance(&v, cx, (row, 0.), now);
        assert!((moved - dy).abs() < 0.01, "{dy}: {moved}");
    }
}

#[test]
fn key_scrolls_faster_than_frames_cross_every_row() {
    let (v, cx) = tall_doc();
    let page = page(&v, cx);
    // Five PageDowns before a frame: more than the rows measured below.
    in_one_update(&v, cx, |v, cx| {
        for _ in 0..5 {
            v.scroll(page, cx);
        }
    });
    cx.run_until_parked();
    let down = scroll_top(&v, cx);
    let moved = measured_distance(&v, cx, (0, 0.), down);
    assert!((moved - 5. * page).abs() < 0.01, "{moved}");
    assert_eq!(
        cx.update(|_, cx| v.read(cx).tabs.active().unwrap().scroll_rest),
        0.
    );
    // And back up, also after Bottom left unmeasured rows above.
    for after_bottom in [false, true] {
        if after_bottom {
            cx.dispatch_action(Bottom);
            redraw(&v, cx);
        }
        let from = scroll_top(&v, cx);
        in_one_update(&v, cx, |v, cx| {
            for _ in 0..3 {
                v.scroll(-page, cx);
            }
        });
        cx.run_until_parked();
        let up = scroll_top(&v, cx);
        let moved = measured_distance(&v, cx, from, up);
        assert!((moved + 3. * page).abs() < 0.01, "{after_bottom}: {moved}");
    }
}

#[test]
fn key_scrolls_stop_at_the_edges() {
    let (v, cx) = tall_doc();
    let page = page(&v, cx);
    // Past the top: nothing is left waiting, so no frame after frame.
    cx.dispatch_action(PageDown);
    in_one_update(&v, cx, |v, cx| {
        v.scroll(-3. * page, cx);
        let tab = v.tabs.active_mut().unwrap();
        assert_eq!(tab.scroll_rest, 0.);
        assert!(!tab.continue_scroll());
    });
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    // Past the bottom, from just above it.
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let bottom = scroll_top(&v, cx);
    cx.dispatch_action(ScrollUp);
    in_one_update(&v, cx, |v, cx| {
        v.scroll(3. * page, cx);
        assert_eq!(v.tabs.active().unwrap().scroll_rest, 0.);
    });
    assert_eq!(scroll_top(&v, cx), bottom);
    // Space goes on to the end and stays there.
    cx.dispatch_action(PageDown);
    assert_eq!(scroll_top(&v, cx), bottom);
}

/// 400 paragraphs: one line each, but the last 40 many lines long.
fn tall_end_doc() -> (Entity<Viewer>, &'static mut VisualTestContext) {
    let mut md = String::new();
    for i in 0..400 {
        if i < 360 {
            md.push_str(&format!("Paragraph {i}.\n\n"));
        } else {
            md.push_str(&format!("Paragraph {i}: {}\n\n", "more words ".repeat(60)));
        }
    }
    let (v, cx) = open(vec![(PathBuf::from("/x/tall-end.md"), parsed(&md))]);
    redraw(&v, cx);
    (v, cx)
}

#[test]
fn dragging_the_thumb_to_the_end_shows_the_end() {
    let (v, cx) = tall_end_doc();
    let (w, h, thumb) = thumb_now(&v, cx);
    let x = px(w - 5.);
    let grab = point(x, px(TAB_BAR_HEIGHT + thumb.len / 2.));
    cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
    // To the bottom of the track, a step at a time like a real drag, and
    // held there for a few frames.
    for y in [h / 2., h - 10., h + 100.] {
        cx.simulate_mouse_move(point(x, px(y)), MouseButton::Left, Default::default());
        cx.run_until_parked();
    }
    for _ in 0..3 {
        redraw(&v, cx);
    }
    let dragged = scroll_top(&v, cx);
    cx.simulate_mouse_up(
        point(x, px(h + 100.)),
        MouseButton::Left,
        Default::default(),
    );
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), dragged, "the release doesn't move it");
    // Where End goes.
    cx.dispatch_action(Top);
    cx.dispatch_action(Bottom);
    redraw(&v, cx);
    let end = scroll_top(&v, cx);
    assert!(end.0 > 390, "{end:?}");
    assert_eq!(dragged, end);
    // The thumb, now sized from the real heights, sits at the end.
    let (_, _, thumb) = thumb_now(&v, cx);
    assert!(
        (thumb.top + thumb.len - (h - TAB_BAR_HEIGHT)).abs() < 0.5,
        "{thumb:?}"
    );
    // And back up to the very top.
    let on_thumb = point(x, px(TAB_BAR_HEIGHT + thumb.top + thumb.len / 2.));
    cx.simulate_mouse_down(on_thumb, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(point(x, px(h / 2.)), MouseButton::Left, Default::default());
    cx.simulate_mouse_move(point(x, px(-100.)), MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    cx.simulate_mouse_up(point(x, px(-100.)), MouseButton::Left, Default::default());
}

#[test]
fn dragging_the_thumb_mid_track_follows_the_estimate() {
    let (v, cx) = tall_end_doc();
    let (w, h, thumb) = thumb_now(&v, cx);
    let track = h - TAB_BAR_HEIGHT;
    let x = px(w - 5.);
    let grab_y = TAB_BAR_HEIGHT + thumb.len / 2.;
    cx.simulate_mouse_down(point(x, px(grab_y)), MouseButton::Left, Default::default());
    let (content, avg) = cx.update(|_, cx| {
        let d = v.read(cx).thumb_drag.unwrap();
        (d.content, d.avg)
    });
    // Just short of the bottom end: still the frozen estimate, no jump to
    // the end. Checked before a frame measures the rows there.
    let room = track - thumb.len;
    let pos = scroll::position_for_thumb(room - 1., thumb.len, content, track, track);
    let mut want = (0, 0.);
    let got = in_one_update(&v, cx, |v, cx| {
        let tab = v.tabs.active().unwrap();
        want = scroll::locate(pos, tab.list.item_count(), |ix| {
            measured(&tab.list, ix).estimate(avg)
        });
        v.drag_thumb(grab_y + room - 1., cx);
    });
    assert!((dragged_thumb(&v, cx).unwrap().top - (room - 1.)).abs() < 1e-3);
    assert_eq!(got.0, want.0);
    assert!((got.1 - want.1).abs() < 0.01, "{got:?} vs {want:?}");
    assert!(got.0 < 395, "{got:?}");
}

#[test]
fn going_down_right_after_bottom_is_already_at_the_end() {
    let (v, cx) = tall_doc();
    let t0 = Instant::now();
    // Bottom parks the scroll top past the last row until the next frame:
    // that's the end of the document, not rows waiting for a height.
    in_one_update(&v, cx, |v, cx| {
        v.tabs.active_mut().unwrap().scroll_to_end();
        v.scroll(500., cx);
        let tab = v.tabs.active_mut().unwrap();
        assert_eq!(tab.scroll_rest, 0., "nothing left to wait for");
        tab.motion.wheel(100., t0);
        assert!(!tab.advance_motion(at(t0, 16)), "the glide is over");
        // Up is another matter: the rows above get their heights first.
        v.scroll(-500., cx);
        assert_eq!(v.tabs.active().unwrap().scroll_rest, -500.);
    });
    cx.run_until_parked();
    let end = with_tab(&v, cx, |tab| {
        let (above, content, _) = tab.extent();
        content - above
    });
    assert!(
        (end - 500. - viewport_height(cx)).abs() < 0.01,
        "500 px above the end: {end}"
    );
}

#[test]
fn going_up_right_after_bottom_with_measured_tall_tail_is_not_lost() {
    // Visit the bottom first so the tall final paragraph is already measured,
    // then jump to Bottom and press Up in the same update (before layout
    // resolves the end sentinel). The Up step must not be consumed against the
    // sentinel and lost when GPUI positions the viewport at the end.
    let mut md = String::new();
    for i in 0..40 {
        md.push_str(&format!("Short paragraph {i}.\n\n"));
    }
    md.push_str(&"very long final paragraph words ".repeat(300));
    let (v, cx) = open(vec![(PathBuf::from("/x/tall-last.md"), parsed(&md))]);
    cx.dispatch_action(Bottom);
    cx.run_until_parked();
    let at_end = scroll_top(&v, cx);

    in_one_update(&v, cx, |v, cx| {
        v.tabs.active_mut().unwrap().scroll_to_end();
        v.scroll(-60., cx);
        assert_eq!(
            v.tabs.active().unwrap().scroll_rest,
            -60.,
            "sentinel must defer upward scroll until layout"
        );
    });
    cx.run_until_parked();
    let after_up = scroll_top(&v, cx);
    assert!(
        after_up.0 < at_end.0 || after_up.1 < at_end.1 - 30.,
        "Up after warm Bottom was lost: at_end={at_end:?}, after_up={after_up:?}"
    );
}

#[test]
fn leaving_the_bottom_thumb_pin_by_one_pixel_does_not_jump_back() {
    let (v, cx) = tall_end_doc();
    let (w, h, thumb) = thumb_now(&v, cx);
    let track = h - TAB_BAR_HEIGHT;
    let room = track - thumb.len;
    let x = px(w - 5.);
    let grab_y = TAB_BAR_HEIGHT + thumb.len / 2.;
    cx.simulate_mouse_down(point(x, px(grab_y)), MouseButton::Left, Default::default());

    // Drag to the bottom end and let layout measure the tall final rows.
    cx.simulate_mouse_move(
        point(x, px(grab_y + room + 10.)),
        Some(MouseButton::Left),
        Default::default(),
    );
    cx.run_until_parked();
    let pinned = scroll_top(&v, cx);
    assert!(pinned.0 >= 390, "expected to reach tall tail: {pinned:?}");

    // Move just 1 px up from the bottom pin: must stay near the end instead
    // of jumping back to the stale drag-start estimate (~row 375).
    cx.simulate_mouse_move(
        point(x, px(grab_y + room - 1.)),
        Some(MouseButton::Left),
        Default::default(),
    );
    cx.run_until_parked();
    let left_pin = scroll_top(&v, cx);
    assert!(
        left_pin.0 >= pinned.0.saturating_sub(2),
        "leaving bottom pin by 1px jumped from {pinned:?} to {left_pin:?}"
    );
    cx.simulate_mouse_up(
        point(x, px(grab_y + room - 1.)),
        MouseButton::Left,
        Default::default(),
    );
}

#[test]
fn pending_scroll_waits_for_resize_layout_before_consuming_distance() {
    // Queue a pending upward scroll, then narrow the window before the next
    // frame. `Viewer::render` must defer consuming `scroll_rest` on the resize
    // frame while GPUI still holds stale heights from the old width.
    let mut md = String::new();
    for i in 0..80 {
        md.push_str(&format!(
            "Paragraph {i}: {}\n\n",
            "wrapping text ".repeat(20)
        ));
    }
    let (v, cx) = open(vec![(PathBuf::from("/x/resize-pending.md"), parsed(&md))]);
    cx.dispatch_action(Bottom);
    cx.run_until_parked();
    let before = scroll_top(&v, cx);

    // Queue an upward scroll and resize narrower before the deferred refresh.
    cx.update(|window, cx| {
        v.update(cx, |this, cx| {
            this.tabs.active_mut().unwrap().scroll_rest = -200.;
            cx.notify();
        });
        window.resize(size(px(360.), px(600.)));
    });
    cx.run_until_parked();
    assert_eq!(
        with_tab(&v, cx, |t| t.scroll_rest),
        0.,
        "pending scroll must still finish after resize layout"
    );
    // Consuming -200px after resize layout must move 200px at the new (narrow)
    // row heights, not ~3x farther using stale pre-resize heights.
    let top = scroll_top(&v, cx);
    let moved = measured_distance(&v, cx, before, top);
    assert!(
        (moved + 200.).abs() < 1.,
        "expected ~-200px at narrowed width, moved {moved}px (before={before:?}, after={top:?})"
    );
}

/// Where the first line of an image block that starts the document is: its
/// left edge and the middle of its line.
fn first_row_origin(cx: &mut VisualTestContext) -> (f32, f32) {
    let w = cx.update(|window, _| f32::from(window.viewport_size().width));
    let column = w.min(render::CONTENT_MAX_WIDTH);
    // Centered column, `px_8` side padding, `pt_8` above the first row.
    ((w - column) / 2. + 32., TAB_BAR_HEIGHT + 32. + 10.)
}

/// Opens `path` showing `src` in a new window and clicks `dx` px right of
/// the first row's left edge.
fn click_first_row_of(
    path: PathBuf,
    src: &str,
    dx: f32,
) -> (Entity<Viewer>, &'static mut VisualTestContext) {
    let (v, cx) = open(vec![(path, parsed(src))]);
    cx.run_until_parked();
    // Images loaded since the first frame: lay them out.
    redraw(&v, cx);
    let (x, y) = first_row_origin(cx);
    cx.simulate_click(point(px(x + dx), px(y)), Default::default());
    cx.run_until_parked();
    (v, cx)
}

/// `click_first_row_of` for `/docs/images.md`, returning the URL handed to
/// the system, if any.
fn click_first_row(src: &str, dx: f32) -> Option<String> {
    let (_, cx) = click_first_row_of(PathBuf::from("/docs/images.md"), src, dx);
    cx.opened_url()
}

#[test]
fn repeated_unsupported_scheme_images_are_each_clickable() {
    // Two identical `ftp://` images used the URL as their ElementId, so
    // they shared click state and only one of them could be clicked.
    let src = "![a](ftp://x/a.png) ![a much longer alt text for the second one](ftp://x/a.png)";
    for dx in [5., 200.] {
        assert_eq!(
            click_first_row(src, dx).as_deref(),
            Some("ftp://x/a.png"),
            "click at +{dx}px"
        );
    }
}

/// An image cache that serves `image` for every resource.
struct OneImage(Arc<gpui::RenderImage>);

impl gpui::ImageCache for OneImage {
    fn load(
        &mut self,
        _: &gpui::Resource,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Result<Arc<gpui::RenderImage>, gpui::ImageCacheError>> {
        Some(Ok(self.0.clone()))
    }
}

/// The rows of a document under an image cache, recording each row's height.
struct CachedRows {
    rows: DocRows,
    cache: Entity<OneImage>,
    heights: Rc<RefCell<Vec<f32>>>,
}

impl Render for CachedRows {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let heights = self.heights.clone();
        let rows = &self.rows;
        gpui::image_cache(self.cache.clone()).child(
            div()
                .w(px(920.))
                .on_children_prepainted(move |bounds, _, _| {
                    *heights.borrow_mut() =
                        bounds.iter().map(|b| f32::from(b.size.height)).collect()
                })
                .children((0..rows.rows.len()).map(|ix| {
                    render::render_row(&rows.doc, &rows.rows[ix], ix, &rows.rcx, window, cx, None)
                })),
        )
    }
}

fn frame(height: u32, delay_ms: u32) -> image::Frame {
    image::Frame::from_parts(
        image::RgbaImage::new(10, height),
        0,
        0,
        image::Delay::from_numer_denom_ms(delay_ms, 1),
    )
}

#[test]
fn animated_images_advance_past_their_first_frame() {
    // A real two-frame GIF reaches GPUI as an animated image.
    let dir = TempDir::new("gif");
    let path = dir.join("anim.gif");
    {
        let mut gif = image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        gif.encode_frames([frame(10, 1), frame(10, 1)]).unwrap();
    }
    let cx = Box::leak(Box::new(TestAppContext::single()));
    let resource = gpui::Resource::Path(Arc::from(path.as_path()));
    let (task, _) = cx.update(|cx| cx.fetch_asset::<gpui::ImgResourceLoader>(&resource));
    cx.run_until_parked();
    let decoded = futures::FutureExt::now_or_never(task).expect("GIF decoded");
    assert_eq!(decoded.unwrap().frame_count(), 2);

    // GPUI keeps an image's frame (and requests the next one) only for an
    // `img` with an ElementId; without one, an animated image stays on its
    // first frame. The frames here differ in height, so the row's height
    // says which one was laid out: 10 px for the first, 30 for the second,
    // which then stays for an hour.
    let doc = Arc::new(markdown::parse("![anim](anim.gif)"));
    let image = Arc::new(gpui::RenderImage::new(vec![
        frame(10, 1),
        frame(30, 3_600_000),
    ]));
    let heights = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, cx| CachedRows {
        rows: DocRows {
            rows: Arc::new(Rows::from_document(&doc)),
            doc,
            rcx: RenderCx {
                zoom: 1.,
                visual: false,
                grid: None,
                theme: Theme::light(),
                ui_font: fonts().ui,
                mono_font: fonts().mono,
                base_dir: Arc::from(dir.as_ref()),
                viewer: WeakEntity::new_invalid(),
                code_scroll: Default::default(),
                shown: Default::default(),
                selection: None,
                hits: Default::default(),
                copied_code: None,
            },
        },
        cache: cx.new(|_| OneImage(image)),
        heights: heights.clone(),
    });
    let mut seen = Vec::new();
    for _ in 0..4 {
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        seen.push(heights.borrow()[0]);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Row 0: 32 px above, 16 below the image.
    assert_eq!(seen.first(), Some(&(32. + 10. + 16.)), "{seen:?}");
    assert_eq!(seen.last(), Some(&(32. + 30. + 16.)), "{seen:?}");
}

#[test]
fn linked_images_follow_their_link() {
    // A standalone `[![alt](img)](dest)` used to drop `dest`: clicking the
    // image did nothing.
    let dir = TempDir::new("linked-images");
    let base = normalize(&dir);
    image::RgbaImage::new(40, 40)
        .save(base.join("narrow.png"))
        .unwrap();
    image::RgbaImage::new(200, 40)
        .save(base.join("wide.png"))
        .unwrap();
    std::fs::write(base.join("docs.md"), "# Docs").unwrap();
    let page = base.join("index.md");
    let click = |src: &str, dx: f32| {
        let (_, cx) = click_first_row_of(page.clone(), src, dx);
        cx.opened_url()
    };
    // Each badge on a line follows its own link.
    let badges = "[![A](narrow.png)](https://a.example) [![B](wide.png)](https://b.example)";
    assert_eq!(click(badges, 5.).as_deref(), Some("https://a.example"));
    assert_eq!(click(badges, 100.).as_deref(), Some("https://b.example"));
    // An image GPUI can't load follows the link around it, not its own URL.
    let src = "[![d](data:image/png;base64,AAAA)](https://d.example) ![f](ftp://x/f.png)";
    assert_eq!(click(src, 5.).as_deref(), Some("https://d.example"));
    // Without a link, an image isn't clickable.
    assert_eq!(click("![plain](narrow.png)", 5.), None);
    // Links go through the same routing as text links: a Markdown file
    // opens in a tab.
    let (v, cx) = click_first_row_of(page.clone(), "[![Docs](narrow.png)](docs.md)", 5.);
    assert_eq!(cx.opened_url(), None);
    assert_eq!(titles(&v, cx), ["index.md", "docs.md"]);
}

#[test]
fn switching_or_reloading_from_animated_gif_to_static_png_does_not_panic() {
    // Regression: GPUI indexes `RenderImage::data[frame_index]` from the
    // persisted `ImgState`. If two tabs (or a reloaded document) shared the
    // same `GlobalElementId`, switching from an animated GIF on frame >= 1 to
    // a 1-frame PNG at the same row panicked out-of-bounds.
    let dir = TempDir::new("gif-switch");
    let base = normalize(&dir);
    {
        // GIF delays are stored in 10 ms centiseconds: 10 ms for frame 0, then
        // 60 s for frame 1 so `frame_index` stays at 1 after advancing.
        let mut gif = image::codecs::gif::GifEncoder::new(
            std::fs::File::create(base.join("anim.gif")).unwrap(),
        );
        gif.encode_frames([frame(10, 10), frame(10, 60_000)])
            .unwrap();
    }
    image::RgbaImage::new(20, 20)
        .save(base.join("still.png"))
        .unwrap();

    let (v, cx) = open(vec![
        (base.join("png.md"), parsed("![still](still.png)")),
        (base.join("gif.md"), parsed("![anim](anim.gif)")),
    ]);
    // Wait for `anim.gif` to decode (height 10 px -> row 58 px), then advance
    // past its 10 ms frame 0 delay into frame 1.
    for _ in 0..4 {
        cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(25));
    }
    let gif_row_h = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(0)
            .map(|b| f32::from(b.size.height))
    });
    assert_eq!(gif_row_h, Some(32. + 10. + 16.));

    // Switch to `png.md` (1-frame PNG at row 0): must not inherit frame 1.
    // Pump one extra frame so the async PNG decode finishes and lays out.
    cx.dispatch_action(NextTab);
    cx.run_until_parked();
    cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();
    assert_eq!(active(&v, cx).as_deref(), Some("png.md"));
    let png_row_h = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(0)
            .map(|b| f32::from(b.size.height))
    });
    assert_eq!(png_row_h, Some(32. + 20. + 16.));

    // Switch back to `gif.md`, advance past frame 0 again, then live-reload to
    // the 1-frame PNG at row 0: must not panic either.
    cx.dispatch_action(PrevTab);
    for _ in 0..4 {
        cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.update(|_, cx| {
        v.update(cx, |this, cx| {
            this.tabs
                .active_mut()
                .unwrap()
                .replace(parsed("![still](still.png)"));
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| v.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();
    let reloaded_h = cx.update(|_, cx| {
        v.read(cx)
            .active_list()
            .unwrap()
            .bounds_for_item(0)
            .map(|b| f32::from(b.size.height))
    });
    assert_eq!(reloaded_h, Some(32. + 20. + 16.));
}

/// The window point over byte `offset` of the drawn text at selection key
/// `key`: inside the character that starts there, at mid-line.
fn text_point(
    v: &Entity<Viewer>,
    cx: &mut VisualTestContext,
    key: &[u32],
    offset: usize,
) -> gpui::Point<Pixels> {
    cx.run_until_parked();
    cx.update(|_, cx| {
        let tab = v.read(cx).tabs.active().unwrap();
        let hits = tab.hits.borrow();
        let hit = hits
            .iter()
            .find(|h| h.key.0 == key && h.base <= offset && offset <= h.base + h.text.len())
            .unwrap_or_else(|| panic!("no text drawn at {key:?}"));
        let p = hit.layout.position_for_index(offset - hit.base).unwrap();
        point(p.x + px(1.), p.y + hit.layout.line_height() / 2.)
    })
}

fn drag(cx: &mut VisualTestContext, from: gpui::Point<Pixels>, to: gpui::Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
    cx.run_until_parked();
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|c| c.text())
}

fn selected(v: &Entity<Viewer>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| v.read(cx).selected_text())
}

#[test]
fn dragging_selects_text_across_blocks_and_copies_it() {
    // Issue #70: the rendered text couldn't be selected or copied.
    let src = "# Title\n\nFirst paragraph with [a link](#end).\n\n\
               | a | b |\n|---|---|\n| c | d |\n\n```\nlet x = 1;\n```\n\n\
               Last words.\n\n";
    let filler = "Filler paragraph.\n\n".repeat(60);
    let src = format!("{src}{filler}# End\n");
    let (v, cx) = open(vec![(PathBuf::from("/x/sel.md"), parsed(&src))]);
    cx.run_until_parked();

    // From inside the first paragraph to inside the code block, through a
    // table, then back to front: the same text either way.
    let from = text_point(&v, cx, &[1], 6);
    let to = text_point(&v, cx, &[3], 5);
    drag(cx, from, to);
    let want = "paragraph with a link.\n\na\tb\nc\td\n\nlet x";
    assert_eq!(selected(&v, cx).as_deref(), Some(want));
    cx.dispatch_action(CopySelection);
    assert_eq!(clipboard(cx).as_deref(), Some(want));
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some(want)
    );
    drag(cx, to, from);
    assert_eq!(selected(&v, cx).as_deref(), Some(want));

    // A plain click clears it; copying then leaves the clipboard alone.
    let elsewhere = text_point(&v, cx, &[4], 2);
    cx.simulate_click(elsewhere, Default::default());
    cx.run_until_parked();
    assert_eq!(selected(&v, cx), None);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("kept".into()));
    cx.dispatch_action(CopySelection);
    assert_eq!(clipboard(cx).as_deref(), Some("kept"));

    // Dragging within a link selects; it doesn't follow the link (GPUI
    // reports a click when the button goes down and up on the same link).
    let link = text_point(&v, cx, &[1], 23);
    let link_end = text_point(&v, cx, &[1], 26);
    drag(cx, link, link_end);
    assert_eq!(selected(&v, cx).as_deref(), Some("lin"));
    assert_eq!(scroll_top(&v, cx), (0, 0.));
    // A click on it still follows it.
    cx.simulate_click(link, Default::default());
    cx.run_until_parked();
    assert_ne!(scroll_top(&v, cx), (0, 0.));
    assert_eq!(selected(&v, cx), None);
}

#[test]
fn double_and_triple_clicks_select_words_and_lines() {
    let src = "Some words_here, more.\n\n```\nfirst line\nsecond line\n```\n";
    let (v, cx) = open(vec![(PathBuf::from("/x/sel.md"), parsed(src))]);
    let click = |cx: &mut VisualTestContext, p, count| {
        cx.simulate_event(MouseDownEvent {
            position: p,
            modifiers: Default::default(),
            button: MouseButton::Left,
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: p,
            modifiers: Default::default(),
            button: MouseButton::Left,
            click_count: count,
        });
        cx.run_until_parked();
    };
    let word = text_point(&v, cx, &[0], 8);
    click(cx, word, 2);
    assert_eq!(selected(&v, cx).as_deref(), Some("words_here"));
    let line = text_point(&v, cx, &[1], 13);
    click(cx, line, 3);
    assert_eq!(selected(&v, cx).as_deref(), Some("second line"));
    // Shift+click extends from where the selection started.
    let start = text_point(&v, cx, &[0], 5);
    click(cx, start, 1);
    let end = text_point(&v, cx, &[1], 5);
    cx.simulate_click(
        end,
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    cx.run_until_parked();
    assert_eq!(
        selected(&v, cx).as_deref(),
        Some("words_here, more.\n\nfirst")
    );
}

#[test]
fn preview_drag_out_of_link_paragraph_keeps_next_link_clickable() {
    // #102: Dragging out of a paragraph with links and releasing in another paragraph
    // must not leave InteractiveText's mouse_down stuck for the next link click.
    let pad = (0..40).map(|i| format!("filler {i}\n")).collect::<String>();
    let src =
        format!("See [Link A](#sec) and [Link B](#sec).\n\nSecond paragraph.\n\n{pad}\n# Sec\n");
    let dir = TempDir::new("link-drag-out");
    let path = dir.join("links.md");
    std::fs::write(&path, &src).unwrap();
    let (v, cx) = open(vec![load(path)]);

    let start = text_point(&v, cx, &[0], 1);
    let end = text_point(&v, cx, &[1], 6);
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    assert!(selected(&v, cx).is_some());

    // Clear selection, then click Link A: must jump to #sec instead of entering live edit.
    cx.dispatch_action(Cancel);
    assert_eq!(selected(&v, cx), None);
    let link_a = text_point(&v, cx, &[0], 6);
    cx.simulate_click(link_a, Default::default());
    assert!(
        with_tab(&v, cx, |t| t.live().is_none()
            && t.list.logical_scroll_top().item_ix > 0),
        "Link A must scroll to #sec after a prior cross-paragraph drag"
    );
}

#[test]
fn preview_table_word_survives_context_menu_click() {
    // #103: Click 1 enters live edit on a real file; click 2/3 still allow right-click
    // Copy and populate Linux primary selection.
    let dir = TempDir::new("preview-cell-copy");
    let path = dir.join("doc.md");
    std::fs::write(&path, "| Hello world here | B |\n| --- | --- |\n| 1 | 2 |").unwrap();
    let (v, cx) = open(vec![load(path)]);

    let word = text_point(&v, cx, &[0, 0, 0], 7);
    cx.simulate_click(word, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_event(MouseDownEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some("world")
    );
    cx.simulate_mouse_down(word, MouseButton::Right, Default::default());
    let copy = cx
        .debug_bounds("menu-copy")
        .expect("right-click on live Preview selection must open Copy menu");
    cx.simulate_mouse_down(copy.center(), MouseButton::Left, Default::default());
    assert_eq!(clipboard(cx).as_deref(), Some("world"));
}

#[test]
fn preview_double_and_triple_click_support_context_menu_copy_and_primary() {
    // #103: Click 1 enters live edit on a real file; click 2/3 still allow right-click
    // Copy and populate Linux primary selection.
    let dir = TempDir::new("preview-dbl-copy");
    let path = dir.join("doc.md");
    std::fs::write(&path, "Hello world here\n\nSecond paragraph").unwrap();
    let (v, cx) = open(vec![load(path)]);

    let word = text_point(&v, cx, &[0], 7);
    cx.simulate_click(word, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_event(MouseDownEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some("world")
    );
    cx.simulate_mouse_down(word, MouseButton::Right, Default::default());
    let copy = cx
        .debug_bounds("menu-copy")
        .expect("right-click on live Preview selection must open Copy menu");
    cx.simulate_mouse_down(copy.center(), MouseButton::Left, Default::default());
    assert_eq!(clipboard(cx).as_deref(), Some("world"));

    // Triple-click selects the entire line and updates Copy + primary selection.
    cx.simulate_event(MouseDownEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: word,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 3,
    });
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some("Hello world here")
    );
    cx.simulate_mouse_down(word, MouseButton::Right, Default::default());
    let copy = cx
        .debug_bounds("menu-copy")
        .expect("right-click on triple-click selection must open Copy menu");
    cx.simulate_mouse_down(copy.center(), MouseButton::Left, Default::default());
    assert_eq!(clipboard(cx).as_deref(), Some("Hello world here"));
}

#[test]
fn preview_live_drag_from_link_in_other_paragraph_selects_only_target_paragraph() {
    // #104: While live-editing Paragraph 1 (even with unsaved edits), dragging from a
    // link in Paragraph 2 must select only the dragged text in Paragraph 2 and copy it.
    let dir = TempDir::new("live-link-drag");
    let path = dir.join("drag.md");
    std::fs::write(
        &path,
        "First paragraph here.\n\nSee [Example](https://example.com) for more details.",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Enter live edit in Paragraph 1 and make an unsaved edit.
    let p1 = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p1, Default::default());
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().ix), 0);
    cx.simulate_input("X");

    // Drag from `Example` in Paragraph 2 across `for more`.
    let link_start = text_point(&v, cx, &[1], 4);
    let drag_end = text_point(&v, cx, &[1], 20);
    cx.simulate_mouse_down(link_start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(drag_end, Some(MouseButton::Left), Default::default());
    cx.simulate_mouse_up(drag_end, MouseButton::Left, Default::default());

    let sel = selected(&v, cx).expect("dragging from link must select text");
    assert!(
        !sel.contains("First") && !sel.contains("FXirst"),
        "drag from Paragraph 2 link must not select from Paragraph 1: {sel:?}"
    );
    assert!(
        sel.contains("Example") && sel.contains("for more"),
        "expected dragged text from Paragraph 2, got: {sel:?}"
    );
    cx.dispatch_action(CopySelection);
    assert_eq!(clipboard(cx).as_deref(), Some(sel.as_str()));

    // Plain-clicking a link while a table grid selection is active must still follow it.
    let pad = (0..40).map(|i| format!("filler {i}\n")).collect::<String>();
    let src =
        format!("| A | B |\n| --- | --- |\n| 1 | 2 |\n\nJump to [Sec](#sec).\n\n{pad}\n# Sec\n");
    let dir = TempDir::new("grid-then-link");
    let path = dir.join("grid_link.md");
    std::fs::write(&path, &src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(cell, Default::default());
    cx.simulate_keystrokes("end shift-right");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_some()));
    let link = text_point(&v, cx, &[1], 9);
    cx.simulate_click(link, Default::default());
    assert!(
        with_tab(&v, cx, |t| t.list.logical_scroll_top().item_ix > 0),
        "plain-clicking a link while a table grid is selected must still follow the link"
    );
}

#[test]
fn select_all_escape_reload_and_the_context_menu() {
    let src = "# Title\n\n- one\n- two\n\nEnd.\n";
    let (v, cx) = open(vec![(PathBuf::from("/x/sel.md"), parsed(src))]);
    cx.run_until_parked();
    cx.dispatch_action(SelectAll);
    assert_eq!(
        selected(&v, cx).as_deref(),
        Some("Title\n\none\ntwo\n\nEnd.")
    );
    // Escape clears the selection.
    cx.dispatch_action(Cancel);
    assert_eq!(selected(&v, cx), None);

    // A right click opens the menu; Copy is there once text is selected.
    cx.dispatch_action(SelectAll);
    let p = text_point(&v, cx, &[2], 1);
    cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(p, MouseButton::Right, Default::default());
    cx.run_until_parked();
    let copy = cx.debug_bounds("menu-copy").expect("the menu shows Copy");
    cx.simulate_click(copy.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("Title\n\none\ntwo\n\nEnd."));
    // The click went to the menu, which closed, and kept the selection.
    assert!(cx.update(|_, cx| v.read(cx).menu.is_none()));
    assert!(selected(&v, cx).is_some());
    // Escape closes an open menu before it clears the selection.
    cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
    cx.run_until_parked();
    cx.dispatch_action(Cancel);
    assert!(cx.update(|_, cx| v.read(cx).menu.is_none()));
    assert!(selected(&v, cx).is_some());
    // A click elsewhere closes it too.
    cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
    cx.run_until_parked();
    let elsewhere = text_point(&v, cx, &[0], 1);
    cx.simulate_click(elsewhere, Default::default());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| v.read(cx).menu.is_none()));

    // A reload drops the selection, whose positions may be stale.
    cx.dispatch_action(SelectAll);
    cx.update(|_, cx| {
        v.update(cx, |this, cx| {
            this.tabs.active_mut().unwrap().replace(parsed("# New\n"));
            cx.notify();
        })
    });
    assert_eq!(selected(&v, cx), None);
}

#[test]
fn nested_blocks_render_one_level_deeper() {
    // Headings and cells inside a list item, a quote or a footnote are drawn
    // as nested (no top-level spacing), and cells keep their alignment.
    for (src, want) in [
        ("# Top\n", "heading-depth-0"),
        ("- #### In a list\n", "heading-depth-1"),
        ("> #### In a quote\n", "heading-depth-1"),
        ("Ref[^1].\n\n[^1]: #### In a footnote\n", "heading-depth-1"),
        ("- a\n\n  - #### Deeper\n", "heading-depth-2"),
    ] {
        let (_, cx) = open(vec![(PathBuf::from("/x/n.md"), parsed(src))]);
        cx.run_until_parked();
        assert!(cx.debug_bounds(want).is_some(), "{src:?}: {want}");
    }
    let src = "| l | c | r | n |\n|:--|:-:|--:|---|\n| 1 | 2 | 3 | 4 |\n";
    let (_, cx) = open(vec![(PathBuf::from("/x/t.md"), parsed(src))]);
    cx.run_until_parked();
    // `|`: a line between the cell and the one before it.
    for cell in [
        "cell-0-Left",
        "cell-1-Center|",
        "cell-2-Right|",
        "cell-3-Left|",
    ] {
        assert!(cx.debug_bounds(cell).is_some(), "{cell}");
    }
}

#[test]
fn a_click_goes_to_the_nearest_character_boundary() {
    let (v, cx) = open(vec![(PathBuf::from("/x/c.md"), parsed("Wide WWW text\n"))]);
    cx.run_until_parked();
    let (layout, text) = cx.update(|_, cx| {
        let tab = v.read(cx).tabs.active().unwrap();
        let hits = tab.hits.borrow();
        (hits[0].layout.clone(), hits[0].text.clone())
    });
    let a = layout.position_for_index(5).unwrap();
    let b = layout.position_for_index(6).unwrap();
    let y = a.y + layout.line_height() / 2.;
    let at = |frac: f32| closest_index(&layout, &text, point(a.x + (b.x - a.x) * frac, y));
    // The left part of a "W" is before it, the right part after it.
    assert_eq!(at(0.25), 5);
    assert_eq!(at(0.75), 6);
    // Past the end of the line: its end.
    assert_eq!(
        closest_index(&layout, &text, point(px(5000.), y)),
        text.len()
    );
}

#[test]
fn double_click_in_a_later_chunk_of_a_split_code_block() {
    // A code block longer than `CODE_CHUNK_LINES` is split into rows; a
    // position in a later chunk counts from the start of the whole block.
    let code: String = (0..100).map(|i| format!("word{i} other\n")).collect();
    let src = format!("```\n{code}```\n");
    let (v, cx) = open(vec![(PathBuf::from("/x/code.md"), parsed(&src))]);
    cx.run_until_parked();
    // Line 70 is in the second chunk, below the first screen.
    cx.dispatch_action(PageDown);
    cx.run_until_parked();
    let offset = code.find("word70").unwrap() + 2;
    let drawn = cx.update(|_, cx| {
        let tab = v.read(cx).tabs.active().unwrap();
        let hits = tab.hits.borrow();
        hits.iter()
            .any(|h| h.base > 0 && (h.base..h.base + h.text.len()).contains(&offset))
    });
    assert!(drawn, "line 70 must be drawn, in a chunk after the first");
    let p = text_point(&v, cx, &[0], offset);
    cx.simulate_event(MouseDownEvent {
        position: p,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.run_until_parked();
    assert_eq!(selected(&v, cx).as_deref(), Some("word70"));
}

#[test]
fn a_right_click_moves_an_open_context_menu() {
    let (v, cx) = open(vec![(PathBuf::from("/x/m.md"), parsed("One.\n\nTwo.\n"))]);
    let one = text_point(&v, cx, &[0], 1);
    let two = text_point(&v, cx, &[1], 1);
    for p in [one, two] {
        cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(p, MouseButton::Right, Default::default());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| v.read(cx).menu), Some(p));
    }
    // Without a selection, Copy is there but does nothing.
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("kept".into()));
    let copy = cx.debug_bounds("menu-copy").expect("the menu shows Copy");
    cx.simulate_click(copy.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("kept"));
}

#[test]
fn source_preview_save_and_conflict() {
    let dir = TempDir::new("edit");
    let path = dir.join("draft.md");
    std::fs::write(&path, "old").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("jkg");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    cx.simulate_keystrokes("backspace ctrl-z");
    cx.dispatch_action(ToggleEdit);
    assert!(active_text(&v, cx).contains("second"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "jkg\nsecond");
    cx.dispatch_action(ToggleEdit);
    cx.simulate_input("!");
    std::fs::write(&path, "from another editor").unwrap();
    v.update(cx, |v, cx| v.poll_changes(cx));
    cx.dispatch_action(Reload);
    cx.dispatch_action(Save);
    cx.dispatch_action(CloseTab);
    cx.update(|_, cx| {
        let t = v.read(cx).tabs.active().unwrap();
        assert!(t.dirty() && t.confirm_close.is_some());
        assert!(t.warning.is_some());
        assert_eq!(t.editor.as_ref().unwrap().buffer.text, "jkg\nsecond!");
    });
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "from another editor"
    );
}

#[test]
fn new_drafts_keep_independent_history() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("hello");
    cx.dispatch_action(NewFile);
    cx.simulate_input("world");
    cx.dispatch_action(PrevTab);
    cx.simulate_keystrokes("ctrl-z ctrl-shift-z");
    cx.dispatch_action(ToggleEdit);
    assert!(active_text(&v, cx).contains("hello"));
    cx.dispatch_action(NextTab);
    cx.dispatch_action(ToggleEdit);
    assert!(active_text(&v, cx).contains("world"));
    cx.dispatch_action(Quit);
    assert_eq!(titles(&v, cx).len(), 2);
    settings_click(cx, "discard");
    assert!(with_tab(&v, cx, |t| t.confirm_close == Some(CloseRequest::Quit)));
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.confirm_close.is_none() && t.dirty()));
}

#[test]
fn save_dialog_targets_original_tab_and_can_cancel() {
    let dir = TempDir::new("save-as");
    let path = dir.join("note.md");
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("original");
    cx.dispatch_action(Save);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(cx.update(|_, cx| v.read(cx).tabs.active().unwrap().dirty()));
    cx.dispatch_action(SaveAs);
    cx.dispatch_action(NewFile);
    cx.simulate_input("second");
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    assert_eq!(titles(&v, cx), ["note.md", "Untitled.md"]);
    assert_eq!(active(&v, cx).as_deref(), Some("Untitled.md"));
    cx.dispatch_action(PrevTab);
    cx.simulate_input("!");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "original!");
}

#[test]
fn save_preserves_read_only_files_and_keeps_the_draft() {
    let dir = TempDir::new("read-only");
    let path = dir.join("notes.md");
    std::fs::write(&path, "original").unwrap();
    let original = std::fs::metadata(&path).unwrap().permissions();
    let mut permissions = original.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    cx.dispatch_action(ToggleEdit);
    cx.simulate_input("edited");
    cx.dispatch_action(Save);
    std::fs::set_permissions(&path, original).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    cx.update(|_, cx| {
        let t = v.read(cx).tabs.active().unwrap();
        assert!(t.dirty());
        assert!(t.warning.as_ref().unwrap().contains("Save As"));
    });
}

#[test]
fn toggling_modes_follows_the_visible_section_in_both_directions() {
    let dir = TempDir::new("toggle-scroll");
    let path = dir.join("long.md");
    let source = format!("---\ntitle: Hidden\n---\n\n{}", long_doc());
    std::fs::write(&path, &source).unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "section-30", cx));
    let before = scroll_top(&v, cx);
    cx.dispatch_action(ToggleEdit);
    let cursor = cx.update(|_, cx| {
        v.read(cx)
            .tabs
            .active()
            .unwrap()
            .editor
            .as_ref()
            .unwrap()
            .buffer
            .head
    });
    assert_eq!(cursor, source.find("## Section 30").unwrap());
    cx.dispatch_action(ToggleEdit);
    assert_eq!(scroll_top(&v, cx), before);
    cx.dispatch_action(ToggleEdit);
    // Scroll up twelve source lines, leaving the cursor in Section 30.
    touchpad(cx, 12. * 24., TouchPhase::Moved);
    cx.dispatch_action(ToggleEdit);
    assert_eq!(top_heading(&v, cx), "Section 27");
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("ctrl-end");
    cx.simulate_input("new ending");
    cx.dispatch_action(ToggleEdit);
    assert!(scroll_top(&v, cx).0 > 100);
    assert!(active_text(&v, cx).contains("new ending"));
}

#[test]
fn switching_back_to_an_unchanged_preview_keeps_caret_and_selection() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.dispatch_action(ToggleEdit);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("shift-left");
    for _ in 0..3 {
        cx.dispatch_action(ToggleEdit);
        cx.dispatch_action(ToggleEdit);
        v.update(cx, |v, _| {
            assert_eq!(v.editor().unwrap().buffer.selection(), 4..5)
        });
    }
}

#[test]
fn switching_inside_code_tracks_the_line_not_just_the_chunk() {
    let dir = TempDir::new("toggle-code");
    let path = dir.join("code.md");
    let code = (0..300).map(|i| format!("line {i}\n")).collect::<String>();
    std::fs::write(&path, format!("```\n{code}```\n")).unwrap();
    let (v, cx) = open(vec![load(path)]);
    cx.dispatch_action(ToggleEdit);
    // Move 90 source lines at the shared wheel speed, then finish the glide.
    wheel_lines(cx, -90. * 24. / scroll::WHEEL_LINE_PX);
    settle(&v, cx);
    cx.dispatch_action(ToggleEdit);
    cx.run_until_parked();
    let (row, y) = scroll_top(&v, cx);
    assert_eq!(row, 1);
    assert!((y - 25. * 20.25).abs() < 3., "offset {y}");
}

fn scrolling_editor() -> (Entity<Viewer>, &'static mut VisualTestContext) {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    v.update(cx, |v, cx| {
        v.tabs.active_mut().unwrap().editor = Some(Box::new(Editor::new("line\n".repeat(240))));
        cx.notify();
    });
    cx.run_until_parked();
    (v, cx)
}

#[test]
fn editor_touchpad_tracks_then_flings_until_interrupted() {
    let (v, cx) = scrolling_editor();
    for _ in 0..4 {
        touchpad(cx, -30., TouchPhase::Moved);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(with_tab(&v, cx, |t| t.motion_room().up), 120.);
    touchpad(cx, 0., TouchPhase::Ended);
    assert_eq!(motion_active(&v, cx), !cfg!(target_os = "macos"));
    let moved = with_tab(&v, cx, |t| t.motion_room().up);
    assert!(moved >= 120.);
    if cfg!(target_os = "macos") {
        return;
    }
    std::thread::sleep(Duration::from_millis(25));
    redraw(&v, cx);
    assert!(with_tab(&v, cx, |t| t.motion_room().up) > moved);
    touchpad(cx, 10., TouchPhase::Moved);
    assert!(!motion_active(&v, cx));
}

#[test]
fn editor_wheel_glides_and_stops_at_edges_and_on_input() {
    let (v, cx) = scrolling_editor();
    wheel_lines(cx, -3.);
    assert!(motion_active(&v, cx));
    touchpad_x(cx, -30.);
    settle(&v, cx);
    assert!((with_tab(&v, cx, |t| t.motion_room().up) - 96.).abs() < 0.01);
    wheel_lines(cx, 9.);
    settle(&v, cx);
    assert_eq!(with_tab(&v, cx, |t| t.motion_room().up), 0.);
    touchpad(cx, -100_000., TouchPhase::Moved);
    assert_eq!(with_tab(&v, cx, |t| t.motion_room().down), 0.);
    wheel_lines(cx, 3.);
    cx.simulate_keystrokes("down");
    assert!(!motion_active(&v, cx));
    wheel_lines(cx, -3.);
    cx.simulate_input("x");
    assert!(!motion_active(&v, cx));
    wheel_lines(cx, -3.);
    cx.dispatch_action(ToggleEdit);
    assert!(!motion_active(&v, cx));
}

#[test]
fn editor_motion_is_independent_of_unmeasured_preview_rows() {
    let (v, cx) = scrolling_editor();
    let start = Instant::now();
    with_tab(&v, cx, |tab| {
        // A newly opened preview can still be waiting for its first layout.
        tab.list.reset(1);
        assert!(tab.unmeasured());
        let available = tab.motion_room().down;
        assert!(available > 200.);
        tab.motion.wheel(200., start);
        assert!(!tab.advance_motion(at(start, 200)));
        let room = tab.motion_room();
        assert_eq!(room.up, 200.);
        assert_eq!(room.down, available - 200.);
    });
}

#[test]
fn live_click_edit_and_move_between_blocks() {
    let dir = TempDir::new("live");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Heading\n\nCafé here\n\nLast").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[1], 5);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("!");
    assert!(with_tab(&v, cx, |tab| tab.dirty()));
    let p = text_point(&v, cx, &[2], 0);
    cx.simulate_click(p, Default::default());
    assert!(active_text(&v, cx).contains("Café! here"));
    cx.simulate_input("**hi** ");
    cx.simulate_keystrokes("escape");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# Heading\n\nCafé! here\n\n**hi** Last"
    );
}

#[test]
fn live_empty_draft_and_source_share_history() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("# Title");
    cx.simulate_keystrokes("enter enter");
    cx.simulate_input("Body");
    assert!(active_text(&v, cx).contains("Title"));
    cx.simulate_keystrokes("home shift-end");
    cx.simulate_input("Résumé");
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editing()));
    for _ in "Résumé".chars() {
        cx.simulate_keystrokes("ctrl-z");
    }
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("escape");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "# Title\n\nBody"
    );
}

#[test]
fn live_history_across_blocks_and_list_items() {
    let dir = TempDir::new("live-list");
    let path = dir.join("list.md");
    std::fs::write(&path, "- first\r\n- second\r\n\r\nEnd").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("end");
    cx.simulate_input(" longer");
    cx.simulate_keystrokes("down end");
    cx.simulate_input("!");
    cx.simulate_keystrokes("ctrl-end ctrl-z ctrl-z ctrl-shift-z");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "- first longer\r\n- second\r\n\r\nEnd"
    );
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().range.clone()), 0..14);
}

#[test]
fn live_keeps_the_passage_and_reveals_distant_caret() {
    let dir = TempDir::new("live-scroll");
    let path = dir.join("long.md");
    std::fs::write(&path, long_doc()).unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "section-30", cx));
    let before = scroll_top(&v, cx);
    let p = text_point(&v, cx, &[before.0 as u32], 0);
    cx.simulate_click(p, Default::default());
    assert_eq!(scroll_top(&v, cx), before);
    cx.simulate_keystrokes("end");
    cx.simulate_input("!");
    cx.simulate_keystrokes("escape");
    assert_eq!(scroll_top(&v, cx), before);
    assert_eq!(top_heading(&v, cx), "Section 30!");
    let p = text_point(&v, cx, &[before.0 as u32], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("ctrl-end");
    cx.run_until_parked();
    assert!(scroll_top(&v, cx).0 > 100);
    cx.simulate_keystrokes("ctrl-home");
    cx.run_until_parked();
    assert_eq!(scroll_top(&v, cx).0, 0);
}

#[test]
fn live_click_inside_emphasis_and_replace_selection() {
    let dir = TempDir::new("live-inline");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Start\n\nA **bold** word").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[1], 4);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("shift-right shift-right");
    with_tab(&v, cx, |tab| {
        let row = tab.live_row().unwrap();
        for theme in [Theme::light(), Theme::dark()] {
            let (range, _) = row
                .highlights(theme)
                .into_iter()
                .find(|(_, s)| s.background_color == Some(theme.selection))
                .unwrap();
            assert_eq!(range, 6..8);
        }
    });
    cx.simulate_input("ok");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# Start\n\nA **book** word"
    );
}

#[test]
fn live_click_after_growing_and_shrinking_a_block() {
    let dir = TempDir::new("live-offsets");
    let path = dir.join("note.md");
    std::fs::write(&path, "First\n\nSecond\n\nThird").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("end");
    cx.simulate_input(" with enough extra text to shift every later offset");
    let p = text_point(&v, cx, &[2], 2);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("!");
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("home shift-end");
    cx.simulate_input("One");
    let p = text_point(&v, cx, &[1], 3);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("?");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "One\n\nSec?ond\n\nTh!ird"
    );
}

#[test]
fn preview_is_editable_without_a_mode_change() {
    let dir = TempDir::new("always-edit");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Title\n\nSecond").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    assert!(with_tab(&v, cx, |t| t.editor.is_none()));
    let p = text_point(&v, cx, &[1], 3);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("!");
    assert!(with_tab(&v, cx, |t| !t.editing() && t.dirty()));
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editing()));
    cx.simulate_input("x");
    cx.dispatch_action(ToggleEdit);
    assert!(!with_tab(&v, cx, |t| t.editing()));
    cx.simulate_input("y");
    cx.simulate_keystrokes("escape");
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("My ");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# My Title\n\nSec!xyond"
    );
}

#[test]
fn preview_accepts_typing_on_open() {
    let dir = TempDir::new("direct-typing");
    let path = dir.join("note.md");
    std::fs::write(&path, "text").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    cx.simulate_input("jkg ");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "jkg text");
    assert!(!with_tab(&v, cx, |t| t.editing()));
}

#[test]
fn preview_typing_replaces_a_dragged_word_at_its_own_position() {
    let dir = TempDir::new("preview-drag");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Heading\n\nSome **bold** text").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let start = text_point(&v, cx, &[1], 5);
    let end = text_point(&v, cx, &[1], 9);
    drag(cx, start, end);
    cx.simulate_input("new");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# Heading\n\nSome **new** text"
    );
}

#[test]
fn preview_replaces_only_the_selected_occurrence() {
    let dir = TempDir::new("preview-repeat");
    let path = dir.join("note.md");
    std::fs::write(&path, "# same same\n\nText").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let first = text_point(&v, cx, &[0], 5);
    let last = text_point(&v, cx, &[0], 9);
    drag(cx, last, first);
    cx.simulate_input("next");
    cx.simulate_keystrokes("escape");
    cx.simulate_input("!");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# same next!\n\nText"
    );
}

#[test]
fn preview_does_not_overwrite_ambiguous_or_multiblock_selections() {
    let dir = TempDir::new("preview-selection");
    let path = dir.join("note.md");
    std::fs::write(&path, "same **same**\n\nNext").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let start = text_point(&v, cx, &[0], 5);
    for block in [0, 1] {
        let end = text_point(&v, cx, &[block], if block == 0 { 9 } else { 2 });
        drag(cx, start, end);
        cx.simulate_input("x");
        assert!(!with_tab(&v, cx, |t| t.dirty()));
    }
}

#[test]
fn obsidian_reveals_only_the_format_at_the_caret() {
    let dir = TempDir::new("inline");
    let path = dir.join("Note.md");
    std::fs::write(&path, "Hello **bold** and *italic* with `code`").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0], 8);
    cx.simulate_click(p, Default::default());
    let shown =
        |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string());
    assert_eq!(shown(cx).trim_end(), "Hello **bold** and italic with code");
    cx.simulate_keystrokes("end");
    assert_eq!(shown(cx).trim_end(), "Hello bold and italic with code");
    cx.simulate_keystrokes("left left");
    assert_eq!(shown(cx).trim_end(), "Hello bold and italic with `code`");
    cx.simulate_input("!");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "Hello **bold** and *italic* with `cod!e`"
    );
}

#[test]
fn obsidian_continues_lists_and_exits_empty_items() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("- [x] done");
    cx.simulate_keystrokes("enter");
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    assert_eq!(text(cx), "- [x] done\n- [ ] ");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("1. one");
    cx.simulate_keystrokes("enter");
    assert_eq!(text(cx), "- [x] done\n\n1. one\n2. ");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("R");
    assert_eq!(text(cx), "R");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), "- [x] done\n\n1. one\n2. ");
}

#[test]
fn obsidian_checkbox_click_is_an_undoable_markdown_edit() {
    let dir = TempDir::new("task");
    let path = dir.join("Note.md");
    std::fs::write(&path, "- [ ] task\n- next").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let mut p = text_point(&v, cx, &[0, 0, 0], 0);
    p.x -= px(16.);
    cx.simulate_click(p, Default::default());
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "- [x] task\n- next"
    );
    cx.simulate_keystrokes("ctrl-z");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "- [ ] task\n- next");
}

#[test]
fn nested_and_quoted_task_checkboxes_toggle_the_clicked_item() {
    let dir = TempDir::new("nested-task");
    let path = dir.join("Tasks.md");
    let initial = "- [ ] Parent\n  - [ ] Child\n\n- Plain\n  - [ ] Sub\n\n> [!NOTE]\n> - [ ] First\n> - [ ] Second\n";
    std::fs::write(&path, initial).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);

    // Click nested `Child` checkbox: must toggle Child, not Parent.
    let mut child = text_point(&v, cx, &[0, 0, 1, 0, 0], 0);
    child.x -= px(16.);
    cx.simulate_click(child, Default::default());
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "- [ ] Parent\n  - [x] Child\n\n- Plain\n  - [ ] Sub\n\n> [!NOTE]\n> - [ ] First\n> - [ ] Second\n"
    );

    // Click nested `Sub` under a plain bullet (item 1 of the same loose list).
    let mut sub = text_point(&v, cx, &[0, 1, 1, 0, 0], 0);
    sub.x -= px(16.);
    cx.simulate_click(sub, Default::default());

    // Click `Second` inside a callout blockquote (block 1).
    let mut quoted = text_point(&v, cx, &[1, 0, 1, 0], 0);
    quoted.x -= px(16.);
    cx.simulate_click(quoted, Default::default());

    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "- [ ] Parent\n  - [x] Child\n\n- Plain\n  - [x] Sub\n\n> [!NOTE]\n> - [ ] First\n> - [x] Second\n"
    );
}

#[test]
fn preview_links_work_in_tables_while_focused_and_on_linked_images() {
    let dir = TempDir::new("preview-links");
    let other = dir.join("other.md");
    std::fs::write(&other, "# Other\n\nTarget doc.\n").unwrap();
    image::RgbaImage::new(60, 40)
        .save(dir.join("badge.png"))
        .unwrap();

    // 1. Links inside tables open directly on click without entering cell edit.
    let main = dir.join("main.md");
    std::fs::write(
        &main,
        "First paragraph.\n\n| [Go](other.md) | plain |\n| --- | --- |\n| a | b |\n\n[Second](other.md)\n\n[![badge](badge.png)](other.md)\n",
    )
    .unwrap();
    let (v, cx) = open(vec![load(main.clone())]);

    let table_link = text_point(&v, cx, &[1, 0, 0], 1);
    cx.simulate_click(table_link, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.title.to_string()),
        "other.md",
        "clicking a link inside a table must open it"
    );
    assert!(with_tab(&v, cx, |t| t.live().is_none()));

    // 2. Switch back to main.md, focus paragraph 1 (live == true), then click link in paragraph 2.
    cx.dispatch_action(PrevTab);
    assert_eq!(with_tab(&v, cx, |t| t.title.to_string()), "main.md");
    let p1 = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p1, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));

    let p2_link = text_point(&v, cx, &[2], 2);
    cx.simulate_click(p2_link, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.title.to_string()),
        "other.md",
        "clicking a link while another row is live-focused must open it"
    );
    assert!(with_tab(&v, cx, |t| t.live().is_none()));

    // 3. Clicking a linked image opens its target without also activating live_click,
    //    both while unfocused and while another row is live-focused.
    cx.dispatch_action(PrevTab);
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.live().is_none()));
    let content_left = text_point(&v, cx, &[0], 0).x;
    let img_bounds = with_tab(&v, cx, |t| t.list.bounds_for_item(4).unwrap());
    let img_click = point(content_left + px(10.), img_bounds.center().y);
    cx.simulate_click(img_click, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.title.to_string()),
        "other.md",
        "clicking a linked image must open its destination"
    );
    assert!(
        with_tab(&v, cx, |t| t.live().is_none()),
        "clicking a linked image must not trigger live_click in the destination tab"
    );

    // Also verify clicking the linked image while paragraph 1 is focused.
    cx.dispatch_action(PrevTab);
    cx.simulate_click(p1, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_click(img_click, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.title.to_string()),
        "other.md",
        "clicking a linked image while another row is live-focused must open it"
    );
    assert!(with_tab(&v, cx, |t| t.live().is_none()));
}

#[test]
fn obsidian_formatting_and_pairs_preserve_the_caret() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    cx.simulate_input("**hi** ");
    assert_eq!(text(cx), "**hi** ");
    cx.simulate_keystrokes("ctrl-i");
    cx.simulate_input("word");
    cx.simulate_keystrokes("ctrl-i");
    cx.simulate_input(" (");
    assert_eq!(text(cx), "**hi** *word* ()");
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(cx), "**hi** *word* ");
    cx.simulate_input("link");
    cx.simulate_keystrokes("ctrl-shift-left ctrl-k");
    cx.simulate_input("url");
    assert_eq!(text(cx), "**hi** *word* [link](url)");
}

#[test]
fn obsidian_shift_selection_crosses_paragraphs_and_undo_restores_them() {
    let dir = TempDir::new("extend");
    let path = dir.join("Note.md");
    std::fs::write(&path, "First\n\nSecond\n\nThird").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let start = text_point(&v, cx, &[0], 4);
    cx.simulate_click(start, Default::default());
    cx.simulate_keystrokes("shift-right shift-right shift-right shift-right");
    cx.simulate_input("!");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "Firs!econd\n\nThird"
    );
    cx.simulate_keystrokes("ctrl-z");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "First\n\nSecond\n\nThird"
    );
}

#[test]
fn obsidian_drag_between_plain_paragraphs_replaces_the_span() {
    let dir = TempDir::new("drag-plain");
    let path = dir.join("Note.md");
    std::fs::write(&path, "First\n\nSecond\n\nThird").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let start = text_point(&v, cx, &[0], 3);
    let end = text_point(&v, cx, &[1], 2);
    drag(cx, start, end);
    cx.simulate_input("…");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "Fir…cond\n\nThird");
}

#[test]
fn obsidian_soft_breaks_survive_moving_away_and_reopening() {
    let dir = TempDir::new("soft-breaks");
    let path = dir.join("Note.md");
    std::fs::write(&path, "hello\nworld\n\nnext").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0], 5);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("!");
    let next = text_point(&v, cx, &[1], 1);
    cx.simulate_click(next, Default::default());
    let first = text_point(&v, cx, &[0], 0);
    let second = text_point(&v, cx, &[0], 7);
    assert!(second.y > first.y);
    cx.dispatch_action(Save);
    let loaded = load(path).1.unwrap().0;
    let Block::Paragraph(text) = &loaded.blocks[0] else {
        panic!()
    };
    assert_eq!(text.text, "hello!\nworld");
}

#[test]
fn fence_edit_keeps_code_visible_and_enter_indents() {
    let dir = TempDir::new("code-enter");
    let path = dir.join("Note.md");
    std::fs::write(
        &path,
        "# Before\n\n```rust\n    let n = 1;\n- literal\n```\n\nAfter",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[1], 7);
    cx.simulate_click(p, Default::default());
    let shown =
        |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string());
    assert_eq!(shown(cx).trim_end(), "    let n = 1;\n- literal");
    cx.simulate_keystrokes("end enter");
    cx.simulate_input("next");
    cx.simulate_keystrokes("down end enter");
    cx.simulate_input("**raw**");
    assert_eq!(
        shown(cx).trim_end(),
        "    let n = 1;\n    next\n- literal\n**raw**"
    );
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "# Before\n\n```rust\n    let n = 1;\n    next\n- literal\n**raw**\n```\n\nAfter"
    );
}

#[test]
fn fence_empty_click_and_first_edit_are_lossless() {
    let dir = TempDir::new("empty-fence");
    let path = dir.join("Note.md");
    let original = "~~~js\r\n~~~\r\n\r\nAfter";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap().center());
    cx.simulate_click(p, Default::default());
    assert!(!with_tab(&v, cx, |t| t.dirty()));
    cx.simulate_input("a");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "~~~js\r\na\r\n~~~\r\n\r\nAfter"
    );
    cx.simulate_keystrokes("ctrl-z");
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}

#[test]
fn fence_enter_after_heading_keeps_previous_block_rendered() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("# Header");
    cx.simulate_keystrokes("enter");
    assert!(active_text(&v, cx).contains("Header"));
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().range.clone()), 9..9);
    cx.simulate_input("body");
    cx.simulate_keystrokes("enter enter");
    cx.simulate_input("next");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "# Header\nbody\n\nnext"
    );
}

#[test]
fn fence_typed_opener_creates_a_body_and_one_closer() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    for ch in ["`", "`", "`", "rs"] {
        cx.simulate_input(ch);
    }
    cx.simulate_keystrokes("enter");
    cx.simulate_input("let x = 1;");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "```rs\nlet x = 1;\n```"
    );
    assert_eq!(
        with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string()),
        "let x = 1; "
    );
}

#[test]
fn fence_arrows_leave_and_reenter_without_touching_delimiters() {
    let dir = TempDir::new("nav");
    let path = dir.join("Note.md");
    let original = "Before\n```rust\n# literal\n```\nAfter";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[1], 3);
    cx.simulate_click(p, Default::default());
    let pos =
        |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    cx.simulate_keystrokes("home backspace left");
    assert_eq!(pos(cx), 6);
    cx.simulate_keystrokes("right");
    assert_eq!(pos(cx), original.find('#').unwrap());
    cx.simulate_keystrokes("end delete down");
    assert_eq!(pos(cx), original.len());
    cx.simulate_keystrokes("home left");
    assert_eq!(pos(cx), original.find("\n```\n").unwrap());
    assert!(!with_tab(&v, cx, |t| t.dirty()));
}

#[test]
fn fence_enter_crosses_a_chunk_boundary_and_undo_restores_it() {
    let dir = TempDir::new("chunk-edit");
    let path = dir.join("Note.md");
    let original = format!("~~~rust\r\n{}  last\r\nnext\r\n~~~", "a\r\n".repeat(63));
    std::fs::write(&path, &original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    with_tab(&v, cx, |t| {
        assert!(t.ensure_editor());
        t.activate(original.find("last").unwrap() + 4, true);
        assert_eq!(
            t.live().unwrap().range.end,
            original.find("last").unwrap() + 4
        );
    });
    redraw(&v, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(
        with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string()),
        "  \nnext "
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        original
    );
}

#[test]
fn fence_crlf_unicode_click_and_plain_enter_keep_offsets() {
    let dir = TempDir::new("crlf-edit");
    let path = dir.join("Note.md");
    let original = "```rust\r\nα\r\n  βγ\r\n```";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], "α\n  β".len());
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        original.replace('γ', "\r\nγ")
    );
}

#[test]
fn fence_down_at_eof_can_start_prose_without_dirtying_on_motion() {
    let dir = TempDir::new("end-fence");
    let path = dir.join("Note.md");
    let original = "```js\nfoo\n```";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 1);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("down");
    assert!(!with_tab(&v, cx, |t| t.dirty()));
    cx.simulate_input("After");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        format!("{original}\nAfter")
    );
    // GPUI dispatches each character as a separate text edit.
    for _ in "After".chars() {
        cx.simulate_keystrokes("ctrl-z");
    }
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        original
    );

    assert!(!with_tab(&v, cx, |t| t.dirty()));
}

#[test]
fn fence_crlf_line_end_is_before_both_bytes() {
    let text = inline::DisplayText::code("α\r\nb\r\nc");
    for (shown, source) in [(2, 2), (3, 4), (4, 5), (5, 7)] {
        assert_eq!(text.source(shown), source);
        assert_eq!(text.display(source), shown);
    }
}

#[test]
fn fence_soft_break_in_prose_keeps_one_editable_paragraph() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string()),
        "hello\n "
    );
    cx.simulate_input("world");
    cx.simulate_keystrokes("enter enter");
    assert!(active_text(&v, cx).contains("world"));
}

#[test]
fn closing_fence_immediately_releases_following_markdown_and_enter_exits() {
    let dir = TempDir::new("close-fence");
    let path = dir.join("Note.md");
    let original = "```rust\nlet x = 1;\n\n# Next\n\n- item";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], "let x = 1;\n".len());
    cx.simulate_click(p, Default::default());
    cx.simulate_input("```");
    let closed = |cx: &mut VisualTestContext| {
        with_tab(&v, cx, |t| {
            assert!(matches!(
                t.doc.blocks.as_slice(),
                [Block::Code { code, .. }, Block::Heading { .. }, Block::List { .. }]
                    if code == "let x = 1;"
            ));
            assert!(!t.live_row().unwrap().text.contains("Next"));
            assert_eq!(
                t.editor.as_ref().unwrap().buffer.head,
                original.find("\n\n").unwrap() + 1 + "```".len()
            );
        })
    };
    closed(cx);
    cx.simulate_keystrokes("ctrl-z");
    assert!(with_tab(&v, cx, |t| t
        .live_row()
        .unwrap()
        .text
        .contains("Next")));
    cx.simulate_keystrokes("ctrl-y");
    closed(cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Outside");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        original.replace("\n# Next", "```\nOutside\n# Next")
    );
}

#[test]
fn closing_fence_respects_marker_length_and_reopens_on_backspace() {
    let dir = TempDir::new("tilde-close");
    let path = dir.join("Note.md");
    std::fs::write(&path, "~~~~js\r\nx\r\n\r\n# After").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("~~~");
    let blocks = |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.doc.blocks.len());
    assert_eq!(blocks(cx), 1);
    cx.simulate_input("~");
    assert_eq!(blocks(cx), 2);
    cx.simulate_keystrokes("backspace");
    assert_eq!(blocks(cx), 1);
    cx.simulate_input("~ ");
    assert_eq!(blocks(cx), 2);
    cx.simulate_input("x");
    assert_eq!(blocks(cx), 1);
}

#[test]
fn closing_fence_inside_multiline_paste_releases_markdown_before_caret() {
    let dir = TempDir::new("paste-fence");
    let path = dir.join("Note.md");
    std::fs::write(&path, "```\nx\n\n# Existing").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p, Default::default());
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("y\n  ````  \nProse".into()));
    cx.simulate_keystrokes("ctrl-v");
    with_tab(&v, cx, |t| {
        assert!(matches!(&t.doc.blocks[0],Block::Code{code,..} if code=="x\ny"));
        assert_eq!(t.live_row().unwrap().text.trim_end(), "Prose");
        assert!(matches!(&t.doc.blocks[2], Block::Heading { .. }));
    });
}

#[test]
fn closing_fence_checks_only_edited_lines_and_skips_ordinary_code() {
    let b = buffer::Buffer::new("print(123)\n``\n  ~~~\t\n```suffix\n```\r\nend".into());
    for row in [0, 1, 3, 5] {
        assert!(!code::possible_closer(&b, b.line(row)));
    }
    for row in [2, 4] {
        let at = b.line(row).end;
        assert!(code::possible_closer(&b, at..at));
    }
    assert!(code::possible_closer(&b, b.lines[1]..b.lines[3]));
}

#[test]
fn quote_enter_exits_with_a_blank_separator_and_preserves_prose() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("> first");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second");
    cx.simulate_keystrokes("enter enter");
    cx.simulate_input("outside");
    cx.simulate_keystrokes("escape");
    with_tab(&v, cx, |t| {
        assert_eq!(
            t.editor.as_ref().unwrap().buffer.text,
            "> first\n> second\n\noutside"
        );
        assert!(matches!(
            t.doc.blocks.as_slice(),
            [Block::Quote { .. }, Block::Paragraph(_)]
        ));
    });
}

#[test]
fn quote_click_maps_repeated_lines_and_shows_only_active_markers() {
    let dir = TempDir::new("quote-click");
    let path = dir.join("Note.md");
    let original = "> **same** line\r\n> same line";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0], "same line\nsam".len());
    cx.simulate_click(p, Default::default());
    with_tab(&v, cx, |t| {
        assert_eq!(
            t.editor.as_ref().unwrap().buffer.head,
            original.rfind("same").unwrap() + 3
        );
        let row = t.live_row().unwrap();
        let highlights = row.highlights(Theme::dark());
        let color = |i| {
            highlights
                .iter()
                .find(|(r, _)| r.contains(&i))
                .and_then(|(_, h)| h.color)
        };
        assert_eq!(highlights[0].0, 0..2);
        assert_eq!(highlights[0].1.fade_out, Some(1.));
        assert_eq!(
            color(row.text.rfind('>').unwrap()),
            Some(Theme::dark().muted)
        );
    });
    cx.simulate_input("!");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "> **same** line\r\n> sam!e line"
    );
}

#[test]
fn quote_drag_replaces_the_correct_repeated_word() {
    let dir = TempDir::new("quote-repeat");
    let path = dir.join("note.md");
    std::fs::write(&path, "> same line\n> same line").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let from = text_point(&v, cx, &[0, 0], 10);
    let to = text_point(&v, cx, &[0, 0], 14);
    drag(cx, from, to);
    cx.simulate_input("new");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "> same line\n> new line"
    );
}

#[test]
fn quote_nested_return_and_list_exit_preserve_outer_quote() {
    for (input, expected) in [
        ("> > Nested", "> > Nested\n> \n> next"),
        ("> - Item", "> - Item\n> \n> next"),
        ("> 1. Item", "> 1. Item\n> \n> next"),
    ] {
        let (v, cx) = open(vec![]);
        cx.dispatch_action(NewFile);
        cx.simulate_input(input);
        cx.simulate_keystrokes("enter enter");
        cx.simulate_input("next");
        cx.simulate_keystrokes("escape");
        assert_eq!(
            with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
            expected
        );
        // Exiting the nested quote or list must leave `next` as its own paragraph
        // inside the outer quote, not a lazy continuation of the previous item.
        let blocks = with_tab(&v, cx, |t| t.doc.blocks.clone());
        assert!(
            matches!(
                blocks.as_slice(),
                [Block::Quote { blocks, .. }]
                    if blocks.len() == 2 && matches!(blocks[1], Block::Paragraph(_))
            ),
            "expected outer quote with separate trailing paragraph for {input:?}, got {blocks:?}"
        );
    }
}

#[test]
fn dash_rule_appears_during_typing_and_survives_enter_and_undo() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("Above");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("---");
    let rule = |cx: &mut VisualTestContext| {
        with_tab(&v, cx, |t| {
            matches!(t.doc.blocks.as_slice(), [Block::Paragraph(_), Block::Rule])
        })
    };
    assert!(rule(cx));
    cx.simulate_keystrokes("ctrl-z");
    assert!(!rule(cx));
    cx.simulate_keystrokes("ctrl-y");
    assert!(rule(cx));
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Below");
    cx.simulate_keystrokes("escape");
    with_tab(&v, cx, |t| {
        assert!(matches!(
            t.doc.blocks.as_slice(),
            [Block::Paragraph(_), Block::Rule, Block::Paragraph(_)]
        ));
        assert_eq!(t.editor.as_ref().unwrap().buffer.text, "Above\n---\nBelow");
    });
}

#[test]
fn tab_strip_reserves_a_fixed_mode_switch_and_reveals_the_active_tab() {
    let (v, cx) = open_docs(&["first.md", "second.md", "third.md", "fourth.md", "last.md"]);
    cx.dispatch_action(NewFile);
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(260.), px(400.)));
    cx.run_until_parked();
    let icon = cx.debug_bounds("mode-switch").expect("mode switch visible");
    let strip = cx.debug_bounds("tab-strip").unwrap();
    assert!(strip.right() <= icon.left() && icon.right() <= px(260.));
    assert!(strip.size.width >= px(215.));
    let visible = |cx: &mut VisualTestContext, selector: &'static str| {
        let tab = cx.debug_bounds(selector).unwrap();
        assert!(
            tab.left() >= strip.left() && tab.right() <= strip.right(),
            "{tab:?} outside {strip:?}"
        );
        tab
    };
    visible(cx, "tab-5");
    cx.simulate_click(icon.center(), Default::default());
    assert!(with_tab(&v, cx, |t| t.editing()));
    cx.simulate_click(icon.center(), Default::default());
    assert!(!with_tab(&v, cx, |t| t.editing()));
    cx.dispatch_action(NextTab);
    visible(cx, "tab-0");
    cx.simulate_event(ScrollWheelEvent {
        position: strip.center(),
        delta: ScrollDelta::Pixels(point(px(-2000.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("mode-switch"), Some(icon));
    let last = visible(cx, "tab-5");
    cx.simulate_click(last.center(), Default::default());
    assert_eq!(active(&v, cx).as_deref(), Some("Untitled.md"));
}

#[test]
fn tab_title_settings_change_only_the_label() {
    let dir = TempDir::new("tab-label");
    let path = dir.join("settings.json");
    let name = "08-nombre-increiblemente-largo-de-archivo-markdown-para-probar.md";
    let (v, cx) = open_docs(&[name]);
    v.update(cx, |v, _| v.prefs = Preferences::read(Some(path.clone())));
    let initial = cx.debug_bounds("tab-0").unwrap().size.width;
    for (id, save, limit) in [
        ("tab-shorter", "cancel-settings", 30),
        ("tab-shorter", "save-settings", 29),
        ("tab-reset", "save-settings", 30),
        ("tab-longer", "save-settings", 31),
    ] {
        cx.dispatch_action(Settings);
        settings_click(cx, id);
        settings_click(cx, save);
        let prefs = Preferences::read(Some(path.clone()));
        let expected = format!("{}...", &name[..limit - 3]);
        assert_eq!(prefs.tab_label(&name.into()).as_ref(), expected);
        assert_eq!(window_title(&v, cx), format!("{name} — mdeditor"));
        let width = cx.debug_bounds("tab-0").unwrap().size.width;
        assert_eq!(width.partial_cmp(&initial), Some(limit.cmp(&30)));
    }
}

#[test]
fn changing_title_length_reveals_the_active_tab_again() {
    let dir = TempDir::new("tab-reveal");
    let names: Vec<_> = (0..12)
        .map(|i| format!("document-with-a-long-filename-{i}.md"))
        .collect();
    let (v, cx) = open_docs(&names.iter().map(String::as_str).collect::<Vec<_>>());
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("settings.json")))
    });
    cx.dispatch_action(NextTab);
    let strip = cx.debug_bounds("tab-strip").unwrap();
    cx.simulate_event(ScrollWheelEvent {
        position: strip.center(),
        delta: ScrollDelta::Pixels(point(px(-2000.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("tab-0").unwrap().left() < strip.left());
    cx.dispatch_action(Settings);
    settings_click(cx, "tab-longer");
    settings_click(cx, "save-settings");
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("tab-0").unwrap().left(), strip.left());
}

#[test]
fn tab_strip_keeps_long_tab_close_button_in_bounds() {
    let (v, cx) = open_docs(&["short.md", &format!("{}.md", "long".repeat(40))]);
    let handle = cx.window_handle();
    cx.simulate_window_resize(handle, size(px(220.), px(400.)));
    cx.run_until_parked();
    let close = cx.debug_bounds("tab-close-1").unwrap();
    assert!(close.right() <= cx.debug_bounds("mode-switch").unwrap().left());
    cx.simulate_click(close.center(), Default::default());
    assert_eq!(active(&v, cx).as_deref(), Some("short.md"));
}

#[test]
fn preview_table_edit_keeps_grid_and_navigates_cells() {
    let dir = TempDir::new("grid");
    let path = dir.join("Test.md");
    std::fs::write(
        &path,
        "| Name | Qty |\n| --- | ---: |\n| same | same |\n| pear | 34 |\n\nAfter",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0, 1, 1], 2);
    cx.simulate_click(p, Default::default());
    let shown =
        |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.live_row().unwrap().text.to_string());
    assert_eq!(shown(cx), "same ");
    let p = text_point(&v, cx, &[0, 1, 0], 2);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("home backspace end delete tab");
    cx.simulate_input("12");
    cx.simulate_keystrokes("enter");
    assert_eq!(shown(cx), "34 ");
    cx.simulate_input("56");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("kiwi");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("fruit");
    cx.simulate_keystrokes("tab shift-tab");
    assert_eq!(shown(cx), "kiwi\nfruit ");
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "| Name | Qty |\n| --- | ---: |\n| same | 12 |\n| pear | 56 |\n| kiwi<br>fruit |  |\n\nAfter"
    );
}

#[test]
fn preview_table_menu_changes_structure_and_undo_restores_source() {
    let dir = TempDir::new("table-actions");
    let path = dir.join("Grid.md");
    let source = "Name | Qty\r\n:--- | ---:\r\nA\\|B | 2\r\n";
    std::fs::write(&path, source).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let p = text_point(&v, cx, &[0, 1, 1], 0);
    cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(p, MouseButton::Right, Default::default());
    cx.run_until_parked();
    let add = cx.debug_bounds("column-left").unwrap();
    cx.simulate_click(add.center(), Default::default());
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let added = "| Name |  | Qty |\r\n| :--- | --- | ---: |\r\n| A\\|B |  | 2 |\r\n";
    assert_eq!(text(cx), added);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), source);
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(text(cx), added);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(text(cx), source);
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("shift-tab");
    cx.simulate_input("Header");
    assert_eq!(
        text(cx),
        "|  | Header |\r\n:--- | ---:\r\nName | Qty\r\nA\\|B | 2\r\n"
    );
}

#[test]
fn preview_table_edge_buttons_and_literal_pipes() {
    let dir = TempDir::new("table-buttons");
    let path = dir.join("Table.md");
    std::fs::write(&path, "| A | B |\n|---|---|").unwrap();
    let (v, cx) = open(vec![load(path)]);
    cx.run_until_parked();
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let add = cx.debug_bounds("add-row").unwrap();
    cx.simulate_click(add.center(), Default::default());
    cx.simulate_input("α|β");
    assert_eq!(text(cx), "| A | B |\n|---|---|\n| α\\|β |  |");
    cx.simulate_keystrokes("left left delete");
    assert_eq!(text(cx), "| A | B |\n|---|---|\n| αβ |  |");
    cx.run_until_parked();
    let add = cx.debug_bounds("add-column").unwrap();
    cx.simulate_click(add.center(), Default::default());
    assert_eq!(text(cx), "| A | B |  |\n| --- | --- | --- |\n| αβ |  |  |");
}

#[test]
fn preview_table_short_headers_have_room_for_bold_text_and_caret() {
    let (v, cx) = open(vec![(
        PathBuf::from("/x/t.md"),
        parsed("| Name | Qty |\n| --- | --- |\n| apple | 12 |"),
    )]);
    let first = text_point(&v, cx, &[0, 0, 0], 0);
    let second = text_point(&v, cx, &[0, 0, 1], 0);
    // 48px for the label, 16px padding, a divider and the trailing caret.
    assert!(second.x - first.x >= px(70.));
}

#[test]
fn grid_drag_copies_and_clears_only_the_rectangle() {
    let dir = TempDir::new("grid-select");
    let path = dir.join("Grid.md");
    let original = "| Name | Qty | Cost |\n| --- | --- | --- |\n| apple | 12 | 10 |\n| pear | 34 | 20 |\n| plum | 56 | 30 |";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let from = text_point(&v, cx, &[0, 2, 1], 1);
    let to = text_point(&v, cx, &[0, 1, 0], 2);
    drag(cx, from, to);
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| apple | 12  |\n| ----- | --- |\n| pear  | 34  |")
    );
    let source = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    assert_eq!(source(cx), original);
    cx.simulate_keystrokes("delete");
    assert_eq!(
        source(cx),
        "| Name | Qty | Cost |\n| --- | --- | --- |\n|  |  | 10 |\n|  |  | 20 |\n| plum | 56 | 30 |"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), original);
}

#[test]
fn grid_drag_handles_move_columns_with_alignment_and_rows_without_separator() {
    let dir = TempDir::new("grid-move");
    let path = dir.join("Grid.md");
    let original =
        "| A | B | C |\r\n| :--- | --- | ---: |\r\n| x\\|y | 2 | z |\r\n| α | 4 | β |\r\n\r\nAfter";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let source = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    cx.run_until_parked();
    let from = cx.debug_bounds("grid-column-0-0").unwrap().center();
    let to = cx.debug_bounds("grid-column-0-2").unwrap().center();
    drag(cx, from, to + point(px(8.), px(0.)));
    let moved =
        "| B | C | A |\r\n| --- | ---: | :--- |\r\n| 2 | z | x\\|y |\r\n| 4 | β | α |\r\n\r\nAfter";
    assert_eq!(source(cx), moved);
    let from = cx.debug_bounds("grid-row-1").unwrap().center();
    let to = cx.debug_bounds("grid-row-2").unwrap().center();
    drag(cx, from, to + point(px(0.), px(6.)));
    assert_eq!(
        source(cx),
        "| B | C | A |\r\n| --- | ---: | :--- |\r\n| 4 | β | α |\r\n| 2 | z | x\\|y |\r\n\r\nAfter"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), moved);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), original);
}

#[test]
fn grid_keyboard_format_cut_and_paste_grows_table_in_one_edit() {
    let dir = TempDir::new("grid-paste");
    let path = dir.join("Grid.md");
    let original =
        "Intro\n\n| A | B | C |\n| :--- | --- | ---: |\n| x | 2 | z |\n| α | 4 | β |\n\nAfter";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    let source = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let first = text_point(&v, cx, &[1, 1, 0], 0);
    cx.simulate_click(first, Default::default());
    cx.simulate_keystrokes("end shift-right shift-down ctrl-b");
    assert!(source(cx).contains("| **x** | **2** | z |\n| **α** | **4** | β |"));
    cx.simulate_keystrokes("ctrl-b");
    assert_eq!(source(cx), original);
    cx.simulate_keystrokes("ctrl-x");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| x   | 2   |\n| --- | --- |\n| α   | 4   |")
    );
    assert!(source(cx).contains("|  |  | z |\n|  |  | β |"));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), original);
    cx.simulate_keystrokes("escape");
    let last = text_point(&v, cx, &[1, 2, 2], 0);
    cx.simulate_click(last, Default::default());
    cx.simulate_keystrokes("ctrl-v");
    let pasted = "Intro\n\n| A | B | C |  |\n| :--- | --- | ---: | --- |\n| x | 2 | z |  |\n| α | 4 | x | 2 |\n|  |  | α | 4 |\n\nAfter";
    assert_eq!(source(cx), pasted);
    // The pasted rectangle stays selected, including the newly added edges.
    let selection = with_tab(&v, cx, |tab| tab.grid_paint().unwrap());
    assert_eq!(selection.rows, 3..=4);
    assert_eq!(selection.cols, 2..=3);
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| x   | 2   |\n| --- | --- |\n| α   | 4   |")
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), original);
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(source(cx), pasted);
    cx.dispatch_action(Save);
    assert_eq!(std::fs::read_to_string(path).unwrap(), pasted);
}

#[test]
fn grid_shift_click_selects_and_paste_accepts_spreadsheet_cells() {
    let dir = TempDir::new("grid-shift");
    let path = dir.join("Grid.md");
    let original = "| A | B | C |\n| --- | --- | --- |\n| x | 2 | z |\n| α | 4 | β |";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let source = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let first = text_point(&v, cx, &[0, 1, 1], 0);
    let last = text_point(&v, cx, &[0, 2, 2], 0);
    cx.simulate_click(last, Default::default());
    cx.simulate_click(
        first,
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| 2   | z   |\n| --- | --- |\n| 4   | β   |")
    );
    cx.write_to_clipboard(ClipboardItem::new_string("a|b\t1\r\n\t**two**\r\n".into()));
    cx.simulate_keystrokes("ctrl-v");
    assert_eq!(
        source(cx),
        "| A | B | C |\n| --- | --- | --- |\n| x | a\\|b | 1 |\n| α |  | **two** |"
    );
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |tab| tab.grid_paint().is_none()));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(source(cx), original);
}

#[test]
fn grid_drag_tracks_each_move_and_select_all_stays_in_the_table() {
    let dir = TempDir::new("grid-drag");
    let path = dir.join("Grid.md");
    let original =
        "Before\n\n| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n\nAfter";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let start = text_point(&v, cx, &[1, 1, 1], 0);
    let left = text_point(&v, cx, &[1, 1, 0], 0);
    let end = text_point(&v, cx, &[1, 2, 2], 0);
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(left, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| 2   | 3   |\n| --- | --- |\n| 5   | 6   |")
    );
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("| A   | B   | C   |\n| --- | --- | --- |\n| 1   | 2   | 3   |\n| 4   | 5   | 6   |")
    );
    assert!(!with_tab(&v, cx, |tab| tab.dirty()));
}

#[test]
fn grid_handle_click_selects_and_escape_cancels_a_pending_move() {
    let dir = TempDir::new("grid-cancel");
    let path = dir.join("Grid.md");
    std::fs::write(&path, "| A | B |\n| --- | --- |\n| a | b |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    cx.run_until_parked();
    let handle = cx.debug_bounds("grid-column-0-0").unwrap().center();
    let end = cx.debug_bounds("grid-column-0-1").unwrap().center() + point(px(8.), px(0.));
    cx.simulate_click(handle, Default::default());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(clipboard(cx).as_deref(), Some("| A   |\n| --- |\n| a   |"));
    cx.simulate_mouse_down(handle, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
    assert_eq!(
        with_tab(&v, cx, |tab| tab.grid_paint().unwrap().marker),
        Some((true, 2))
    );
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    assert!(with_tab(&v, cx, |tab| !tab.dirty() && tab.grid_paint().is_none()));
}

#[test]
fn settings_vim_toggle_cancels_recording() {
    let (v, cx, _dir) = vim_preview_doc("hello");
    settings_click(cx, "settings-button");
    settings_click(cx, "bind-ctrl-j");
    settings_click(cx, "vim");
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
}

#[test]
fn settings_displaced_custom_vim_shortcut_stays_unbound() {
    let (v, cx, dir) = vim_preview_doc("hello");
    settings_click(cx, "settings-button");
    settings_click(cx, "bind-ctrl-j");
    cx.simulate_keystrokes("f8");
    settings_click(cx, "vim");
    settings_click(cx, "bind-ctrl-e");
    cx.simulate_keystrokes("f8");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");
    let saved = Preferences::read(Some(dir.join("prefs.json")));
    assert_eq!(saved.stroke("ctrl-e"), "f8");
    assert_eq!(saved.stroke("ctrl-j"), "");
    v.update(cx, |v, _| assert_eq!(v.prefs, saved));
}

#[test]
fn settings_hidden_vim_shortcuts_yield_to_global_bindings() {
    let (v, cx, dir) = vim_preview_doc("hello");
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");
    settings_click(cx, "bind-ctrl-e");
    cx.simulate_keystrokes("ctrl-j");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");
    let saved = Preferences::read(Some(dir.join("prefs.json")));
    assert_eq!(saved.stroke("ctrl-e"), "ctrl-j");
    assert_eq!(saved.stroke("ctrl-j"), "");
    v.update(cx, |v, _| assert_eq!(v.prefs, saved));
}

#[test]
fn preview_nested_fenced_code_enter_and_tab_behave_like_code() {
    // Blockquote-nested fenced code block (#97).
    let src = "> ```yaml\n> - alpha\n>     indented\n> ```";
    let dir = TempDir::new("nested-fence-quote");
    let path = dir.join("q.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = with_tab(&v, cx, |t| t.hits.borrow()[0].layout.bounds().center());
    cx.simulate_click(p, Default::default());
    // Move to end of `> - alpha` (line 1) and press Enter: must NOT insert `- `.
    cx.simulate_keystrokes("home");
    v.update(cx, |v, _| {
        let b = &mut v.tabs.active_mut().unwrap().editor.as_mut().unwrap().buffer;
        b.goto(b.line(1).end, false);
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(
        buffer_text(&v, cx),
        "> ```yaml\n> - alpha\n> \n>     indented\n> ```"
    );
    // Tab at end of `> - alpha` inserts 4 spaces instead of indenting the prefix.
    cx.simulate_keystrokes("up end tab");
    assert_eq!(
        buffer_text(&v, cx),
        "> ```yaml\n> - alpha    \n> \n>     indented\n> ```"
    );
    // Enter at end of `>     indented` preserves 4-space indentation.
    cx.simulate_keystrokes("down down end enter");
    assert_eq!(
        buffer_text(&v, cx),
        "> ```yaml\n> - alpha    \n> \n>     indented\n>     \n> ```"
    );

    // List-nested fenced code block (#97).
    let src = "- item\n\n  ```yaml\n  - alpha\n      indented\n  ```";
    let dir = TempDir::new("nested-fence-list");
    let path = dir.join("l.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = with_tab(&v, cx, |t| {
        t.hits
            .borrow()
            .iter()
            .find(|h| h.text.contains("alpha"))
            .unwrap()
            .layout
            .bounds()
            .center()
    });
    cx.simulate_click(p, Default::default());
    v.update(cx, |v, _| {
        let b = &mut v.tabs.active_mut().unwrap().editor.as_mut().unwrap().buffer;
        b.goto(b.line(3).end, false);
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(
        buffer_text(&v, cx),
        "- item\n\n  ```yaml\n  - alpha\n  \n      indented\n  ```"
    );
}

#[test]
fn preview_atx_heading_inside_multiline_paragraph_splits_immediately() {
    let dir = TempDir::new("split-heading");
    let path = dir.join("h.md");
    std::fs::write(&path, "Hello\nWorld").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("down home");
    cx.simulate_input("#");
    cx.simulate_input(" ");
    assert_eq!(buffer_text(&v, cx), "Hello\n# World");
    assert_eq!(with_tab(&v, cx, |t| t.rows.len()), 2);
    assert_eq!(
        with_tab(&v, cx, |t| t.live_row().and_then(|r| r.heading)),
        Some(1)
    );
}

#[test]
fn preview_task_checkbox_ignores_unrendered_and_scales_with_zoom() {
    // #99: Quoted task item renders no checkbox while active; clicking left must not toggle.
    let dir = TempDir::new("task-quoted");
    let path = dir.join("q.md");
    std::fs::write(&path, "> - [ ] todo").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    let b = with_tab(&v, cx, |t| t.live().unwrap().caret_bounds(0).unwrap());
    cx.simulate_click(
        point(b.left() - px(14.), b.top() + px(8.)),
        Default::default(),
    );
    assert_eq!(buffer_text(&v, cx), "> - [ ] todo");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));

    // #99: Multi-line / nested task item renders no checkbox while active.
    let dir = TempDir::new("task-nested");
    let path = dir.join("n.md");
    std::fs::write(&path, "- [ ] parent\n  - [ ] child").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    let b = with_tab(&v, cx, |t| t.live().unwrap().caret_bounds(0).unwrap());
    cx.simulate_click(
        point(b.left() - px(14.), b.top() + px(8.)),
        Default::default(),
    );
    assert_eq!(buffer_text(&v, cx), "- [ ] parent\n  - [ ] child");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));

    // #99: Wrapped single-line task item toggles only on line 1, not visual line 2.
    let long = format!("- [ ] {}", "word ".repeat(40));
    let dir = TempDir::new("task-wrapped");
    let path = dir.join("w.md");
    std::fs::write(&path, &long).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    let (caret, row_h) = with_tab(&v, cx, |t| {
        let head = t.editor.as_ref().unwrap().buffer.head;
        let caret = t.live().unwrap().caret_bounds(head).unwrap();
        let row_h = t.list.bounds_for_item(0).unwrap().size.height;
        (caret, row_h)
    });
    let lh = caret.size.height;
    assert!(row_h > lh * 1.5, "expected wrapped task item");
    cx.simulate_click(
        point(caret.left() - px(14.), caret.top() + lh + px(4.)),
        Default::default(),
    );
    assert!(buffer_text(&v, cx).starts_with("- [ ] "));
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    // Clicking the actual checkbox on line 1 still toggles it.
    cx.simulate_click(
        point(caret.left() - px(14.), caret.top() + lh * 0.5),
        Default::default(),
    );
    assert!(buffer_text(&v, cx).starts_with("- [x] "));

    // #113: Checkbox hit target and height scale with zoom (200% and 50%).
    let dir = TempDir::new("task-zoom");
    let path = dir.join("z.md");
    std::fs::write(&path, "- [ ] Task one\n- [x] Task two").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let h_100 = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap().size.height);
    v.update(cx, |v, cx| v.zoom_by(-50, cx));
    cx.run_until_parked();
    let h_50 = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap().size.height);
    assert!(
        h_50 < h_100 - px(10.),
        "50% zoom task item height must shrink with zoom (50%={h_50:?}, 100%={h_100:?})"
    );
    // At 50% zoom, box is 7px wide at [8..=15] left of text; 20px left must not toggle.
    let text_left_50 = with_tab(&v, cx, |t| t.hits.borrow()[0].layout.bounds());
    cx.simulate_click(
        point(text_left_50.left() - px(20.), text_left_50.top() + px(4.)),
        Default::default(),
    );
    assert!(
        with_tab(&v, cx, |t| t
            .editor
            .as_ref()
            .is_none_or(|e| e.buffer.text.starts_with("- [ ]"))),
        "50% zoom click outside 7px box must not toggle"
    );

    // At 200% zoom, box is 28px wide at [8..=36] left of text; 30px left must toggle
    // both when inactive and when active.
    cx.simulate_keystrokes("escape");
    v.update(cx, |v, cx| v.zoom_by(150, cx));
    cx.run_until_parked();
    let r = with_tab(&v, cx, |t| t.hits.borrow()[0].layout.bounds());
    cx.simulate_click(
        point(r.left() - px(20.), r.top() + px(2.)),
        Default::default(),
    );
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .is_none_or(|e| e.buffer.text.starts_with("- [ ]"))));
    cx.simulate_keystrokes("escape");
    cx.simulate_click(
        point(r.left() - px(30.), r.top() + px(16.)),
        Default::default(),
    );
    assert!(
        buffer_text(&v, cx).starts_with("- [x] Task one"),
        "200% zoom inactive checkbox click at -30px must toggle"
    );
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    let active_r = with_tab(&v, cx, |t| {
        let head = t.editor.as_ref().unwrap().buffer.head;
        t.live().unwrap().caret_bounds(head).unwrap()
    });
    cx.simulate_click(
        point(active_r.left() - px(20.), active_r.top() + px(2.)),
        Default::default(),
    );
    assert!(buffer_text(&v, cx).starts_with("- [x] Task one"));
    cx.simulate_click(
        point(active_r.left() - px(30.), active_r.top() + px(16.)),
        Default::default(),
    );
    assert!(
        buffer_text(&v, cx).starts_with("- [ ] Task one"),
        "200% zoom active checkbox click at -30px must toggle"
    );
}

#[test]
fn settings_opens_without_a_file_and_escape_dismisses_it() {
    let (_, cx) = open(vec![]);
    let gear = cx.debug_bounds("settings-button").unwrap();
    cx.simulate_click(gear.center(), Default::default());
    assert!(cx.debug_bounds("settings-panel").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("settings-panel").is_none());
}

fn settings_click(cx: &mut VisualTestContext, id: &'static str) {
    let button = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_click(button.center(), Default::default());
}

#[test]
fn settings_record_save_reopen_and_reset() {
    let dir = TempDir::new("preferences");
    let path = dir.join("config/settings.json");
    let (v, cx) = open(vec![]);
    v.update(cx, |v, cx| {
        v.prefs = Preferences::read(Some(path.clone()));
        v.prefs.clone().install(cx);
    });
    cx.simulate_keystrokes("ctrl-n ctrl-,");
    assert!(cx.debug_bounds("dark").is_none());
    assert!(cx.debug_bounds("theme-select-System").is_some());
    settings_click(cx, "theme-select");
    assert!(cx.debug_bounds("dark").is_some());
    settings_click(cx, "theme-select");
    assert!(cx.update(|_, cx| v.read(cx).panel.as_ref().unwrap().dropdown.is_none()));
    settings_click(cx, "theme-select");
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|_, cx| v.read(cx).panel.as_ref().unwrap().dropdown.is_none()));
    settings_click(cx, "theme-select");
    settings_click(cx, "dark");
    assert!(cx.debug_bounds("theme-select-Dark").is_some());
    assert!(cx.update(|_, cx| v.read(cx).panel.as_ref().unwrap().dropdown.is_none()));
    assert!(cx.update(|_, cx| v.read(cx).current_theme(gpui::WindowAppearance::Light).dark));
    settings_click(cx, "cancel-settings");
    assert!(!cx.update(|_, cx| v.read(cx).current_theme(gpui::WindowAppearance::Light).dark));
    assert!(!path.exists());
    cx.simulate_keystrokes("ctrl-,");
    settings_click(cx, "theme-select");
    settings_click(cx, "light");
    settings_click(cx, "vim");
    settings_click(cx, "bind-ctrl-e");
    cx.simulate_keystrokes("ctrl-n");
    assert_eq!(titles(&v, cx).len(), 1);
    cx.simulate_keystrokes("ctrl-d");
    settings_click(cx, "save-settings");
    let saved = Preferences::read(Some(path.clone()));
    v.update(cx, |v, cx| {
        assert_eq!(v.prefs, saved);
        assert!(v.vim_normal());
        assert!(!v.current_theme(gpui::WindowAppearance::Dark).dark);
        saved.install(cx);
    });
    cx.simulate_keystrokes("ctrl-e");
    assert!(!with_tab(&v, cx, |t| t.editing()));
    cx.simulate_keystrokes("ctrl-d");
    assert!(with_tab(&v, cx, |t| t.editing()));
    cx.simulate_keystrokes("ctrl-,");
    settings_click(cx, "reset-keys");
    settings_click(cx, "save-settings");
    cx.simulate_keystrokes("ctrl-e");
    assert!(!with_tab(&v, cx, |t| t.editing()));
}

#[test]
fn settings_vim_motion_and_insert_in_both_views() {
    let dir = TempDir::new("vim");
    let path = dir.join("note.md");
    std::fs::write(&path, "one café\ntwo\nend").unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")))
    });
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");
    assert!(with_tab(&v, cx, |t| t.editor.is_none()));
    cx.simulate_keystrokes("w");
    let head =
        |cx: &mut VisualTestContext| with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    assert_eq!(head(cx), 4);
    cx.simulate_keystrokes("b l h j");
    assert_eq!(head(cx), 10);
    cx.simulate_keystrokes("k");
    assert_eq!(head(cx), 0);
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("shift-g");
    assert_eq!(head(cx), 14);
    cx.simulate_keystrokes("g g shift-4");
    assert_eq!(head(cx), 7);
    cx.simulate_keystrokes("0 l l i");
    cx.simulate_input("!");
    cx.simulate_keystrokes("escape");
    // x is a command now. Send an actual IME commit without a keydown.
    cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_text_in_range(v, None, "xyz", window, cx)
        })
    });
    assert_eq!(head(cx), 2);
    cx.simulate_keystrokes("a");
    cx.simulate_input("?");
    cx.simulate_keystrokes("escape shift-a");
    cx.simulate_input(".");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "on!?e café.\ntwo\nend"
    );
}

#[test]
fn settings_modal_guards_the_active_draft_and_failed_saves_stay_open() {
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("draft");
    settings_click(cx, "settings-button");
    cx.simulate_input("hidden");
    settings_click(cx, "bind-ctrl-e");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("settings-panel").is_some());
    settings_click(cx, "vim");
    // The test viewer has no config path. A failed write must not apply the draft.
    settings_click(cx, "save-settings");
    assert!(cx.debug_bounds("settings-panel").is_some());
    assert!(!cx.update(|_, cx| v.read(cx).vim_enabled()));
    cx.simulate_keystrokes("escape");
    cx.simulate_input("!");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "draft!"
    );
}

#[test]
fn vim_operators_visual_and_command_input() {
    let dir = TempDir::new("vim-edit");
    let path = dir.join("note.md");
    std::fs::write(&path, "one two\nabc\nxyz").unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")))
    });
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");
    cx.simulate_keystrokes("ctrl-e d w");
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    assert_eq!(text(cx), "two\nabc\nxyz");
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), "one two\nabc\nxyz");
    cx.simulate_keystrokes("ctrl-r");
    assert_eq!(text(cx), "two\nabc\nxyz");
    cx.simulate_keystrokes("shift-; 2 enter ctrl-v j l shift-u");
    assert_eq!(text(cx), "two\nABc\nXYz");
    cx.simulate_keystrokes("g v x");
    assert_eq!(text(cx), "two\nc\nz");
    cx.simulate_keystrokes("g g shift-r");
    cx.simulate_input("é!");
    cx.simulate_keystrokes("ctrl-[ shift-o");
    cx.simulate_input("new");
    cx.simulate_keystrokes("escape");
    assert_eq!(text(cx), "new\né!o\nc\nz");
    cx.simulate_keystrokes("0 2 j r t 2 k x");
    assert_eq!(text(cx), "ew\né!o\nt\nz");
    cx.simulate_keystrokes("shift-; w enter");
    assert_eq!(
        std::fs::read_to_string(dir.join("note.md")).unwrap(),
        text(cx)
    );
}

#[test]
fn numbered_tabs_follow_positions_and_ignore_missing_tabs() {
    let (v, cx) = open_docs(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]);
    v.update(cx, |v, cx| v.prefs.clone().install(cx));
    for (key, name) in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
        .into_iter()
        .enumerate()
    {
        cx.simulate_keystrokes(&format!("ctrl-{}", (key + 1) % 10));
        assert_eq!(active(&v, cx).as_deref(), Some(name));
    }
    cx.simulate_keystrokes("ctrl-1 ctrl-w ctrl-2 ctrl-0");
    assert_eq!(active(&v, cx).as_deref(), Some("c"));
    assert!(with_tab(&v, cx, |t| t.editor.is_none()));
}

#[test]
fn numbered_tabs_can_be_rebound_and_keep_vim_insert_per_tab() {
    let dir = TempDir::new("tab-keys");
    let path = dir.join("settings.json");
    let (v, cx) = open(vec![]);
    v.update(cx, |v, cx| {
        v.prefs = Preferences::read(Some(path.clone()));
        v.prefs.clone().install(cx);
    });
    cx.simulate_keystrokes("ctrl-n ctrl-n ctrl-1 ctrl-e ctrl-,");
    settings_click(cx, "vim");
    let center = cx.debug_bounds("settings-panel").unwrap().center();
    let key = cx.debug_bounds("bind-ctrl-1").unwrap().center();
    cx.simulate_event(ScrollWheelEvent {
        position: center,
        delta: ScrollDelta::Pixels(point(px(0.), center.y - key.y)),
        ..Default::default()
    });
    cx.run_until_parked();
    settings_click(cx, "bind-ctrl-1");
    cx.simulate_keystrokes("alt-1");
    settings_click(cx, "save-settings");
    cx.update(|_, cx| Preferences::read(Some(path)).install(cx));
    cx.simulate_keystrokes("i");
    cx.simulate_input("first");
    cx.simulate_keystrokes("ctrl-2");
    assert_eq!(cx.update(|_, cx| v.read(cx).tabs.active_index()), 1);
    cx.simulate_keystrokes("ctrl-1");
    assert_eq!(cx.update(|_, cx| v.read(cx).tabs.active_index()), 1);
    assert!(cx.update(|_, cx| v.read(cx).vim_normal()));
    cx.simulate_keystrokes("alt-1");
    cx.simulate_input("!");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "first!"
    );
}

#[test]
fn ctrl_backspace_and_ctrl_delete_remove_words_and_respect_boundaries() {
    let dir = TempDir::new("ctrl-backspace");
    let path = dir.join("doc.md");
    std::fs::write(&path, "hello world\n   foo bar\n").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let goto = |cx: &mut gpui::VisualTestContext, at: usize| {
        v.update(cx, |v, _| {
            v.tabs
                .active_mut()
                .unwrap()
                .editor
                .as_mut()
                .unwrap()
                .buffer
                .goto(at, false);
        });
    };

    // Source mode: word deletion, line boundaries, selection, and undo.
    cx.dispatch_action(ToggleEdit);
    goto(cx, "hello world\n   foo bar".len());
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(cx), "hello world\n   foo \n");
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(cx), "hello world\n   \n");
    // Leading spaces stop at line start without crossing the newline.
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(cx), "hello world\n\n");
    // At line start, Ctrl+Backspace deletes just the newline.
    cx.simulate_keystrokes("ctrl-backspace");
    assert_eq!(text(cx), "hello world\n");
    cx.simulate_keystrokes("ctrl-z ctrl-z");
    assert_eq!(text(cx), "hello world\n   \n");

    // Ctrl+Delete from start of line and across newline.
    goto(cx, 0);
    cx.simulate_keystrokes("ctrl-delete");
    assert_eq!(text(cx), " world\n   \n");
    cx.simulate_keystrokes("ctrl-delete");
    assert_eq!(text(cx), "\n   \n");
    cx.simulate_keystrokes("ctrl-delete");
    assert_eq!(text(cx), "   \n");

    // Non-empty selection is deleted as-is.
    cx.simulate_keystrokes("ctrl-a ctrl-backspace");
    assert_eq!(text(cx), "");
}

#[test]
fn ctrl_backspace_and_ctrl_delete_respect_code_fence_and_table_cells() {
    let dir = TempDir::new("ctrl-bs-live");
    let path = dir.join("live.md");
    let original =
        "```rust\n   one two\n```\n\n| left right | second |\n| --- | --- |\n| a b | c |\n";
    std::fs::write(&path, original).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
    let activate = |cx: &mut gpui::VisualTestContext, at: usize| {
        v.update(cx, |v, _| {
            let t = v.tabs.active_mut().unwrap();
            t.ensure_editor();
            t.activate(at, true);
        });
        cx.run_until_parked();
    };

    // Inside a live code block: deletes leading spaces but never crosses the opening fence.
    let one = original.find("one").unwrap();
    activate(cx, one);
    cx.simulate_keystrokes("ctrl-backspace");
    assert!(text(cx).starts_with("```rust\none two\n```"));
    cx.simulate_keystrokes("ctrl-backspace");
    assert!(text(cx).starts_with("```rust\none two\n```"));

    // At the end of a live code block: never crosses the closing fence.
    let end = text(cx).find("\n```").unwrap();
    activate(cx, end);
    cx.simulate_keystrokes("ctrl-delete");
    assert!(text(cx).starts_with("```rust\none two\n```"));

    // Inside a live table cell: deletes words within the cell without touching pipes.
    let cell_end = text(cx).find(" | second").unwrap();
    activate(cx, cell_end);
    cx.simulate_keystrokes("ctrl-backspace");
    assert!(text(cx).contains("| left  | second |"));
    cx.simulate_keystrokes("ctrl-backspace ctrl-backspace");
    assert!(text(cx).contains("|  | second |"));

    // Ctrl+Delete inside a table cell stops at the cell boundary.
    let ab = text(cx).find("a b").unwrap();
    activate(cx, ab);
    cx.simulate_keystrokes("ctrl-delete ctrl-delete ctrl-delete");
    assert!(text(cx).contains("|  | c |"));
}

#[test]
fn code_block_copy_button_copies_full_code_and_resets_feedback_after_one_second() {
    let long_code: String = (0..120).map(|i| format!("line {i}\n")).collect();
    let doc =
        format!("```rust\nfn main() {{}}\n```\n\n```\nplain text\n```\n\n```txt\n{long_code}```\n");
    let (v, cx) = open(vec![(PathBuf::from("/x/code.md"), parsed(&doc))]);

    // First block (with language label): copies code, shows check, does not select or edit.
    let btn0 = cx
        .debug_bounds("code-copy-0")
        .expect("first code block has copy button");
    cx.simulate_click(btn0.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("fn main() {}"));
    assert_eq!(
        cx.update(|_, cx| v.read(cx).copied_code.as_ref().map(|(_, k)| k.clone())),
        Some(selection::Key(vec![0]))
    );
    assert!(with_tab(&v, cx, |t| t.selection.is_none() && t.editor.is_none()));

    // Clicking the second block (no language label) replaces the check target and resets the timer.
    cx.background_executor
        .advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    let btn1 = cx
        .debug_bounds("code-copy-1")
        .expect("unlabeled code block has copy button");
    cx.simulate_click(btn1.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("plain text"));
    assert_eq!(
        cx.update(|_, cx| v.read(cx).copied_code.as_ref().map(|(_, k)| k.clone())),
        Some(selection::Key(vec![1]))
    );

    // 600ms after second click (1200ms after first): check is STILL active because timer reset.
    cx.background_executor
        .advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| v.read(cx).copied_code.as_ref().map(|(_, k)| k.clone())),
        Some(selection::Key(vec![1]))
    );

    // 450ms later (> 1s since second click): check clears automatically.
    cx.background_executor
        .advance_clock(Duration::from_millis(450));
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| v.read(cx).copied_code.clone()), None);

    // Third block (split into multiple Row::CodeChunk rows): copies the entire code block.
    let btn2 = cx
        .debug_bounds("code-copy-2")
        .expect("split code block has copy button on first chunk");
    cx.simulate_click(btn2.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(
        clipboard(cx).as_deref(),
        Some(long_code.trim_end_matches('\n'))
    );
}

#[test]
fn settings_cannot_hide_close_requests() {
    for request in [CloseRequest::Window, CloseRequest::Quit] {
        let (v, cx, _dir) = image_source_doc("draft");
        cx.simulate_input("!");
        let text = buffer_text(&v, cx);
        settings_click(cx, "settings-button");
        assert!(!v.update(cx, |v, cx| v.may_close(request, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("confirm-close-dialog").is_some());
        cx.simulate_keystrokes("escape");
        assert_eq!(buffer_text(&v, cx), text);
        assert!(with_tab(&v, cx, |t| t.dirty() && t.confirm_close.is_none()));
    }
}

#[test]
fn settings_quit_shortcut_shows_confirmation_unless_recording() {
    let (v, cx, _dir) = image_source_doc("draft");
    v.update(cx, |v, cx| v.prefs.clone().install(cx));
    cx.simulate_input("!");
    settings_click(cx, "settings-button");
    settings_click(cx, "bind-ctrl-e");
    cx.simulate_keystrokes("ctrl-q");
    assert!(cx.debug_bounds("confirm-close-dialog").is_none());
    cx.simulate_keystrokes("escape ctrl-q");
    assert!(cx.debug_bounds("confirm-close-dialog").is_some());
    assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.dirty() && t.confirm_close.is_none()));
}

#[test]
fn tab_actions_dismiss_context_menu() {
    let dir = TempDir::new("menu-actions");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "hello").unwrap();
    std::fs::write(&b, "world").unwrap();
    let (v, cx) = open(vec![load(a), load(b)]);
    v.update(cx, |v, cx| v.prefs.clone().install(cx));
    for key in [
        "ctrl-tab",
        "ctrl-shift-tab",
        "ctrl-1",
        "f5",
        "ctrl-w",
        "ctrl-w",
    ] {
        cx.simulate_mouse_down(
            point(px(200.), px(100.)),
            MouseButton::Right,
            Default::default(),
        );
        assert!(cx.update(|_, cx| v.read(cx).menu.is_some()));
        cx.simulate_keystrokes(key);
        assert!(cx.update(|_, cx| v.read(cx).menu.is_none()), "{key}");
    }
}

#[test]
fn confirm_close_shows_centered_floating_dialog_for_unsaved_changes() {
    let dir = TempDir::new("confirm-close-dialog");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "one").unwrap();
    std::fs::write(&b, "two").unwrap();
    let (v, cx) = open(vec![load(a.clone()), load(b.clone())]);

    // Dirty active tab (b.md) and request close -> floating centered dialog appears.
    cx.dispatch_action(ToggleEdit);
    cx.simulate_input("!");
    cx.dispatch_action(CloseTab);
    let dialog = cx
        .debug_bounds("confirm-close-dialog")
        .expect("confirm close dialog is shown");
    let vp = cx.update(|window, _| window.viewport_size());
    assert!(
        (f32::from(dialog.center().y) - f32::from(vp.height) / 2.).abs() < 40.,
        "dialog should be vertically centered: dialog={dialog:?} vp={vp:?}"
    );

    // Escape dismisses the dialog without closing the tab.
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("confirm-close-dialog").is_none());
    assert_eq!(cx.update(|_, cx| v.read(cx).tabs.len()), 2);

    // Reopen and click Save -> saves changes to b.md and closes the tab.
    cx.dispatch_action(CloseTab);
    let save = cx.debug_bounds("save-close").expect("Save button visible");
    cx.simulate_click(save.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| v.read(cx).tabs.len()), 1);
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "!two");

    // Dirty remaining tab (a.md), request close, and click Discard -> closes without saving.
    cx.dispatch_action(ToggleEdit);
    cx.simulate_input("?");
    cx.dispatch_action(CloseTab);
    let discard = cx.debug_bounds("discard").expect("Discard button visible");
    cx.simulate_click(discard.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| v.read(cx).tabs.len()), 0);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "one");
}

#[test]
fn discard_resumes_window_close_across_dirty_tabs() {
    let (v, cx) = open_docs(&["clean.md"]);
    for input in ["one", "two"] {
        cx.dispatch_action(NewFile);
        cx.simulate_input(input);
    }
    assert!(!v.update(cx, |v, cx| v.may_close(CloseRequest::Window, cx)));
    for remaining in [1, 0] {
        let discard = cx.debug_bounds("discard").unwrap();
        cx.simulate_click(discard.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), remaining);
    }
}

#[test]
fn save_new_draft_resumes_window_close_only_after_success() {
    let dir = TempDir::new("save-before-close");
    let path = dir.join("saved.md");
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("keep");
    assert!(!v.update(cx, |v, cx| v.may_close(CloseRequest::Window, cx)));
    settings_click(cx, "save-close");
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    settings_click(cx, "save-close");
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "keep");
}

#[test]
fn zoom_shortcuts_and_wheel_resize_preview_without_creating_buffers() {
    let (v, cx) = open_docs(&["a.md", "b.md"]);
    v.update(cx, |v, cx| v.prefs.clone().install(cx));
    let height = |cx: &mut VisualTestContext| {
        with_tab(&v, cx, |t| {
            assert!(t.editor.is_none());
            t.hits.borrow()[0].layout.line_height()
        })
    };
    let initial = height(cx);
    cx.simulate_keystrokes("ctrl-= ctrl-+");
    assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), 1.2);
    assert!(height(cx) > initial);
    cx.simulate_keystrokes("ctrl--");
    assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), 1.1);
    cx.dispatch_action(PrevTab);
    assert!(height(cx) > initial);
    for (delta, expected) in [
        (ScrollDelta::Lines(point(1., 0.)), 1.1),
        (ScrollDelta::Lines(point(0., -1.)), 1.),
        (ScrollDelta::Pixels(point(px(0.), px(39.))), 1.),
        (ScrollDelta::Pixels(point(px(0.), px(1.))), 1.1),
    ] {
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(300.), px(300.)),
            delta,
            modifiers: gpui::Modifiers {
                control: true,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), expected);
    }
    assert!(cx.debug_bounds("zoom-percent").is_none());
    assert!(cx.debug_bounds("settings-version").is_none());
    cx.dispatch_action(Settings);
    assert!(cx.debug_bounds("zoom-percent").is_some());
    assert!(cx.debug_bounds("settings-version").is_some());
}

#[test]
fn zoom_settings_save_cancel_reset_and_preserve_source() {
    let dir = TempDir::new("zoom");
    let path = dir.join("settings.json");
    let (v, cx) = open(vec![]);
    v.update(cx, |v, cx| {
        v.prefs = Preferences::read(Some(path.clone()));
        v.prefs.clone().install(cx);
    });
    cx.dispatch_action(NewFile);
    cx.simulate_input("first\nsecond");
    cx.simulate_keystrokes("ctrl-= ctrl-,");
    settings_click(cx, "zoom-out");
    settings_click(cx, "cancel-settings");
    assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), 1.1);
    cx.dispatch_action(Settings);
    settings_click(cx, "zoom-in");
    settings_click(cx, "save-settings");
    assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), 1.2);
    assert_eq!(
        cx.update(|_, cx| v.read(cx).prefs.clone()),
        Preferences::read(Some(path))
    );
    assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editing()));
    let [first, second] = cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            [0, 6].map(|at| {
                gpui::EntityInputHandler::bounds_for_range(v, at..at, Bounds::default(), window, cx)
                    .unwrap()
            })
        })
    });
    assert_eq!(second.size.height, px(24. * 1.2));
    assert_eq!(second.origin.y, first.origin.y + second.size.height);
    cx.dispatch_action(Settings);
    settings_click(cx, "zoom-reset");
    settings_click(cx, "save-settings");
    assert_eq!(cx.update(|_, cx| v.read(cx).zoom_factor()), 1.);
    with_tab(&v, cx, |t| {
        assert!(t.dirty());
        assert_eq!(t.editor.as_ref().unwrap().buffer.text, "first\nsecond");
    });
}

#[test]
fn discard_one_tab_does_not_prompt_for_another_dirty_tab() {
    let (v, cx) = open(vec![]);
    for input in ["keep", "discard"] {
        cx.dispatch_action(NewFile);
        cx.simulate_input(input);
    }
    cx.dispatch_action(CloseTab);
    settings_click(cx, "discard");
    assert_eq!(titles(&v, cx).len(), 1);
    with_tab(&v, cx, |t| {
        assert!(t.confirm_close.is_none());
        assert_eq!(t.editor.as_ref().unwrap().buffer.text, "keep");
    });
}

#[test]
fn unsaved_modal_dismisses_with_escape_in_preview_and_blocks_shortcuts() {
    let dir = TempDir::new("modal-escape");
    let a = dir.join("a.md");
    let b = dir.join("b.md");
    std::fs::write(&a, "Alpha\n").unwrap();
    std::fs::write(&b, "Beta\n").unwrap();
    let (v, cx) = open(vec![load(a), load(b)]);
    cx.dispatch_action(PrevTab);
    assert_eq!(with_tab(&v, cx, |t| t.title.to_string()), "a.md");

    // Edit in Live Preview, then exit to unfocused Preview (`key_context == "Viewer"`).
    let p = text_point(&v, cx, &[0], 1);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("!");
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.dirty() && t.live().is_none()));

    // Trigger close modal, verify global shortcuts (Ctrl+Tab, Ctrl+N) are blocked behind it.
    cx.dispatch_action(CloseTab);
    assert!(with_tab(&v, cx, |t| t.confirm_close.is_some()));
    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(with_tab(&v, cx, |t| t.title.to_string()), "a.md");
    cx.simulate_keystrokes("ctrl-n");
    assert_eq!(titles(&v, cx).len(), 2);

    // Pressing Escape in unfocused Preview must dismiss the modal.
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.confirm_close.is_none()));
}

#[test]
fn preview_click_and_escape_does_not_jump_source_back_to_stale_scroll() {
    let dir = TempDir::new("preview-source-escape");
    let path = dir.join("long.md");
    let body = (0..120)
        .map(|i| format!("Paragraph {i} with enough text to fill a row.\n"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, &body).unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Visit Source at line 0, then return to Preview.
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editing()));
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| !t.editing()));

    // Scroll Preview down far from top, click a visible paragraph, press Escape.
    v.update(cx, |v, cx| {
        v.tabs
            .active_mut()
            .unwrap()
            .list
            .scroll_to(gpui::ListOffset {
                item_ix: 60,
                offset_in_item: px(0.),
            });
        cx.notify();
    });
    cx.run_until_parked();
    let p = text_point(&v, cx, &[62], 2);
    cx.simulate_click(p, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_keystrokes("escape");
    assert!(with_tab(&v, cx, |t| t.live().is_none()));

    // Toggling to Source must land around paragraph 60 (~line 120), not jump back to line 0.
    cx.dispatch_action(ToggleEdit);
    let head_row = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        ed.buffer.row(ed.buffer.head)
    });
    assert!(
        head_row >= 100,
        "expected Source to open near scrolled Preview passage, landed at line {head_row}"
    );
}

#[test]
fn scrollbar_track_click_above_thumb_pages_up_with_warning_banner() {
    for open_error in [false, true] {
        check_scrollbar_banner(open_error);
    }
}

fn check_scrollbar_banner(open_error: bool) {
    let dir = TempDir::new("scrollbar-notice");
    let path = dir.join("long.md");
    let body = (0..120)
        .map(|i| format!("Section {i}\n"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, &body).unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Scroll partway down and display a warning banner above the document viewport.
    v.update(cx, |v, cx| {
        let tab = v.tabs.active_mut().unwrap();
        v.open_error = open_error;
        if !open_error {
            tab.warning = Some("Save failed: File changed on disk".into());
        }
        tab.list.scroll_to(gpui::ListOffset {
            item_ix: 50,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();
    // Also exercise the first frame of a global dialog error.
    if !open_error {
        v.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    let click = with_tab(&v, cx, |t| {
        let viewport = t.list.viewport_bounds();
        assert!(f32::from(viewport.top()) > TAB_BAR_HEIGHT);
        let (top, content, _) = t.extent();
        let track = f32::from(viewport.size.height);
        let thumb = scroll::thumb(top, content, track, track).unwrap();
        // Click 10 px above the thumb's visual top (inside the banner-height band).
        let click_y = viewport.top() + px((thumb.top - 10.).max(2.));
        let click_x = viewport.right() - px(4.);
        point(click_x, click_y)
    });
    cx.simulate_mouse_down(click, MouseButton::Left, Default::default());
    let dir = with_tab(&v, cx, |t| t.motion.direction());
    assert_eq!(
        dir, -1.,
        "clicking track above thumb with warning banner should page up"
    );
}

#[test]
fn table_click_after_external_truncation_refreshes_without_panicking() {
    let dir = TempDir::new("table-stale");
    let path = dir.join("doc.md");
    let table = "| A | B |\n| --- | --- |\n".to_owned() + &"| 1 | 2 |\n".repeat(10);
    std::fs::write(&path, &table).unwrap();
    let (v, cx) = open(vec![load(path.clone())]);

    // Externally truncate the file before the 750ms poll fires.
    let target_click = text_point(&v, cx, &[0, 6, 0], 0);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&path, "# Short\n").unwrap();

    // Clicking the stale row must reload cleanly instead of panicking in Buffer::line.
    cx.simulate_click(target_click, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "# Short\n"
    );
}

#[test]
fn table_at_eof_can_exit_below_via_down_or_click() {
    let dir = TempDir::new("table-eof");
    let path = dir.join("eof.md");
    std::fs::write(&path, "| A | B |\n| --- | --- |\n| 1 | 2 |").unwrap();
    let (v, cx) = open(vec![load(path)]);

    let last_cell = text_point(&v, cx, &[0, 1, 1], 0);
    cx.simulate_click(last_cell, Default::default());
    cx.simulate_keystrokes("down");
    cx.simulate_input("Below table");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "| A | B |\n| --- | --- |\n| 1 | 2 |\nBelow table"
    );
}

#[test]
fn short_gfm_table_row_supports_clicking_and_tabbing_into_missing_cells() {
    let dir = TempDir::new("table-short-row");
    let path = dir.join("short.md");
    std::fs::write(
        &path,
        "| Name | Role | Notes |\n| --- | --- | --- |\n| Alice | Dev |\n| Bob | QA | ok |",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Tab from `Dev` into the missing 3rd cell and type `hi`.
    let dev = text_point(&v, cx, &[0, 1, 1], 1);
    cx.simulate_click(dev, Default::default());
    cx.simulate_keystrokes("tab");
    cx.simulate_input("hi");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "| Name | Role | Notes |\n| --- | --- | --- |\n| Alice | Dev | hi |\n| Bob | QA | ok |"
    );
}

#[test]
fn compact_table_vim_visual_deletion() {
    for keys in ["w v d i", "w v c", "w v shift-; d enter i"] {
        let (v, cx, _dir) = vim_preview_doc("A|B\n---|---\nfoo|bar");
        cx.simulate_keystrokes(keys);
        cx.simulate_input("C");
        assert_eq!(buffer_text(&v, cx), "A| C|\n---|---\nfoo|bar", "{keys}");
    }
}

#[test]
fn compact_table_refill_without_padding() {
    let src = "A|B\n---|---\nfoo|bar";
    let (v, cx, _dir) = vim_preview_doc(src);
    cx.simulate_keystrokes("i tab backspace");
    cx.simulate_input("C");
    assert_eq!(buffer_text(&v, cx), "A| C|\n---|---\nfoo|bar");
}

#[test]
fn compact_table_clearing_keeps_columns() {
    for (at, key, row, expected) in [
        ("A", "delete", 0, ["", "B"]),
        ("B", "end backspace", 0, ["A", ""]),
        ("foo", "delete", 2, ["oo", "bar"]),
        ("foo", "ctrl-delete", 2, ["", "bar"]),
        ("bar", "ctrl-a backspace", 2, ["foo", ""]),
        ("foo", "ctrl-a ctrl-x", 2, ["", "bar"]),
    ] {
        let src = "A | B\n--- | ---\nfoo | bar";
        let dir = TempDir::new("compact-table");
        let path = dir.join("table.md");
        std::fs::write(&path, src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        v.update(cx, |v, cx| {
            let t = v.tabs.active_mut().unwrap();
            assert!(t.ensure_editor());
            t.activate(src.find(at).unwrap(), true);
            cx.notify();
        });
        cx.simulate_keystrokes(key);
        let text = buffer_text(&v, cx);
        let line = text.lines().nth(row).unwrap();
        assert_eq!(
            markdown::table_cells(line)
                .into_iter()
                .map(|r| &line[r])
                .collect::<Vec<_>>(),
            expected,
            "{key}: {text}"
        );
        assert!(matches!(
            markdown::parse_editor(&text).blocks.as_slice(),
            [Block::Table { .. }]
        ));
        let col = usize::from(matches!(at, "B" | "bar"));
        with_tab(&v, cx, |t| {
            let live = t.live().unwrap();
            assert_eq!(live.cell.unwrap().col, col);
            assert_eq!(t.editor.as_ref().unwrap().buffer.head, live.range.start);
        });
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(buffer_text(&v, cx), src);
    }
}

#[test]
fn table_cell_word_shortcuts_inline_br_escaping_and_ime_stay_intact() {
    let dir = TempDir::new("table-cell-edge");
    let path = dir.join("cells.md");
    std::fs::write(&path, "| A | B |\n| --- | --- |\n| `<br>` |  |").unwrap();
    let (v, cx) = open(vec![load(path)]);

    // 1. Inline code `<br>` must not split into two lines while editing.
    let code_cell = text_point(&v, cx, &[0, 1, 0], 1);
    cx.simulate_click(code_cell, Default::default());
    assert!(
        !with_tab(&v, cx, |t| t.live_row().unwrap().text.contains('\n')),
        "inline code `<br>` must not be displayed as a newline"
    );

    // 2. Multiline cell word deletion must delete `<br>` atomically, not corrupt it.
    cx.simulate_keystrokes("tab");
    cx.simulate_input("hello");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("world");
    cx.simulate_keystrokes("ctrl-left ctrl-backspace");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "| A | B |\n| --- | --- |\n| `<br>` | helloworld |"
    );

    // 3. Typing `\` then `|` in a cell must keep column structure intact,
    //    and typing `\` before a closing `|` in a compact cell must not merge columns.
    cx.simulate_keystrokes("end");
    cx.simulate_input("\\");
    cx.simulate_input("|");
    cx.simulate_keystrokes("escape");
    assert_eq!(
        with_tab(&v, cx, |t| match &t.doc.blocks[0] {
            Block::Table { header, rows, .. } => (header.len(), rows[0].len()),
            other => panic!("expected table, got {other:?}"),
        }),
        (2, 2)
    );

    // 4. Multi-byte IME preedit containing `|` inside a table cell must not panic.
    let b_cell = text_point(&v, cx, &[0, 1, 1], 0);
    cx.simulate_click(b_cell, Default::default());
    cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v,
                None,
                "あ|",
                Some(0..2),
                window,
                cx,
            );
            let marked = gpui::EntityInputHandler::marked_text_range(v, window, cx);
            assert!(marked.is_some());
        });
    });
}

#[test]
fn empty_code_block_double_and_triple_click_and_after_fence_delete_preserve_closing_fence() {
    let dir = TempDir::new("empty-fence");
    let path = dir.join("code.md");
    std::fs::write(&path, "```\n```\n\nImportant text below.").unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Click inside empty code block, then double-click and triple-click it.
    let bounds = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap());
    let click = point(bounds.center().x, bounds.center().y);
    cx.simulate_click(click, Default::default());
    cx.simulate_mouse_down(click, MouseButton::Left, Default::default());
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: click,
        modifiers: Default::default(),
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_input("x");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "```\nx\n```\n\nImportant text below."
    );

    // On a file ending with a code fence, pressing Delete on AfterFence must not jump back into code.
    let eof_path = dir.join("eof.md");
    std::fs::write(&eof_path, "```\nhi\n```").unwrap();
    let (v, cx) = open(vec![load(eof_path)]);
    let row0 = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap());
    let below = point(row0.center().x, row0.bottom() + px(40.));
    cx.simulate_click(below, Default::default());
    let before = with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    cx.simulate_keystrokes("delete");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        before
    );
    assert!(with_tab(&v, cx, |t| t.live().unwrap().trailing));
}

#[test]
fn display_math_blocks_record_distinct_starts_for_live_editing() {
    let dir = TempDir::new("math-starts");
    let path = dir.join("math.md");
    let src = "Before math\n$$\nx^2 + y^2 = z^2\n$$\nAfter math";
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);

    let doc = crate::markdown::parse_editor(src);
    assert_eq!(doc.blocks.len(), 3);
    assert_eq!(doc.starts[0], 0);
    assert_eq!(doc.starts[1], src.find("$$").unwrap());
    assert_eq!(doc.starts[2], src.find("After math").unwrap());

    // Clicking the math block (row 1) must edit the `$$...$$` formula, not `Before math`.
    let math_bounds = with_tab(&v, cx, |t| t.list.bounds_for_item(1).unwrap());
    cx.simulate_click(math_bounds.center(), Default::default());
    let live_text = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        let r = ed.live.as_ref().unwrap().range.clone();
        ed.buffer.text[r].to_owned()
    });
    assert_eq!(live_text, "$$\nx^2 + y^2 = z^2\n$$");

    // Clicking `After math` (row 2) must edit only `After math`.
    let after = text_point(&v, cx, &[2], 2);
    cx.simulate_click(after, Default::default());
    let live_text = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        let r = ed.live.as_ref().unwrap().range.clone();
        ed.buffer.text[r].to_owned()
    });
    assert_eq!(live_text, "After math");
}

#[test]
fn multi_block_live_selection_highlights_quotes_and_drags_across_tables() {
    let dir = TempDir::new("live-multi-sel");
    let path = dir.join("sel.md");
    std::fs::write(
        &path,
        "Para above\n\n> Quoted text here\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nPara below",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);

    // 1. Shift-selecting upward from single-block quote into `Para above` must highlight `[1, 0]`.
    let q0 = text_point(&v, cx, &[1, 0], 6);
    cx.simulate_click(q0, Default::default());
    cx.simulate_keystrokes("shift-up shift-up");
    let quote_range = with_tab(&v, cx, |t| {
        t.selection
            .as_ref()
            .and_then(|s| s.range_in(&selection::Key(vec![1, 0]), 0..16))
    });
    assert_eq!(
        quote_range,
        Some(0..6),
        "single-block quote must receive exact selection highlight in rendered_selection"
    );

    // 2. Dragging from `Para above` across the table into `Para below` must not hijack into table grid.
    cx.simulate_keystrokes("escape");
    let start = text_point(&v, cx, &[0], 2);
    let mid = text_point(&v, cx, &[2, 0, 0], 0);
    let end = text_point(&v, cx, &[3], 4);
    cx.simulate_click(start, Default::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(mid, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    with_tab(&v, cx, |t| {
        assert!(
            t.live().and_then(|l| l.grid).is_none(),
            "dragging from prose across a table must not switch to table grid mode"
        );
        let ed = t.editor.as_ref().unwrap();
        let sel = ed.buffer.selection();
        assert!(ed.buffer.text[sel].contains("Para below".get(..4).unwrap()));
        assert!(ed.buffer.text[ed.buffer.selection()].contains("Quoted"));
    });
}

#[test]
fn vim_escape_exits_live_preview_source_toggle_resets_state_and_insert_arrows_keep_dot_clean() {
    let dir = TempDir::new("vim-core");
    let path = dir.join("doc.md");
    std::fs::write(
        &path,
        "First paragraph\n\nSecond paragraph\n\nThird paragraph",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")));
    });
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");

    // #21: Escape in clean Normal mode exits Live Preview.
    let p0 = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p0, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_keystrokes("escape");
    assert!(
        with_tab(&v, cx, |t| t.live().is_none()),
        "Escape in clean Vim Normal mode must exit Live Preview"
    );

    // #22: Toggling Source -> Preview while in Visual mode resets Vim state so clicking
    // another paragraph and pressing `d` does not silently delete everything in between.
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("g g v");
    assert_eq!(
        cx.update(|_, cx| v.read(cx).vim_state().unwrap().label()),
        "VISUAL"
    );
    cx.dispatch_action(ToggleEdit);
    assert_eq!(
        cx.update(|_, cx| v.read(cx).vim_state().unwrap().label()),
        "NORMAL"
    );
    let p2 = text_point(&v, cx, &[2], 2);
    cx.simulate_click(p2, Default::default());
    cx.simulate_keystrokes("d");
    assert!(
        with_tab(&v, cx, |t| {
            t.editor
                .as_ref()
                .unwrap()
                .buffer
                .text
                .contains("First paragraph")
        }),
        "toggling Source -> Preview must clear Visual mode before returning to Preview"
    );

    // #25: Moving with arrow keys during Vim Insert mode must not capture intervening lines into `.`.
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("escape g g i down down");
    cx.simulate_input("!");
    cx.simulate_keystrokes("escape G .");
    let text = with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone());
    assert_eq!(
        text, "First paragraph\n\n!Second paragraph\n\n!Third paragraph",
        "`.` repeat must only insert `!`, not intervening lines"
    );
}

#[test]
fn vim_table_gutter_offset_zoomed_paging_and_ctrl_r_settings_guard() {
    let dir = TempDir::new("vim-ui");
    let path = dir.join("table.md");
    let body = "| ColA | ColB |\n| --- | --- |\n| left | right |\n\n".to_owned()
        + &(0..80)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
    std::fs::write(&path, &body).unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")));
    });
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");

    // #29: Attempting to rebind Save to Ctrl+R while Vim mode is enabled must show an error.
    settings_click(cx, "bind-ctrl-r");
    cx.simulate_keystrokes("alt-r");
    settings_click(cx, "bind-ctrl-s");
    cx.simulate_keystrokes("ctrl-r");
    assert!(
        cx.update(|_, cx| v.read(cx).panel.as_ref().unwrap().error.is_some()),
        "Settings must reject binding Ctrl+R while Vim mode is enabled"
    );
    cx.simulate_keystrokes("escape");
    settings_click(cx, "save-settings");

    // #27: Activate editor in Vim mode (gutter appears), then click left edge of column 2.
    let c0 = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(c0, Default::default());
    cx.run_until_parked();
    let c1_left = text_point(&v, cx, &[0, 1, 1], 0);
    cx.simulate_click(c1_left, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| t.live().and_then(|l| l.cell).map(|c| c.col)),
        Some(1),
        "clicking the left edge of column 2 in Vim mode must focus column 2"
    );

    // #28: Vim Ctrl+F paging must scale with zoom (200% zoom moves roughly half as many lines as 100%).
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("g g ctrl-f");
    let row_100 = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        ed.buffer.row(ed.buffer.head)
    });
    for (key, expected) in [("ctrl-k", 0), ("ctrl-j", row_100)] {
        cx.simulate_keystrokes(key);
        assert_eq!(
            with_tab(&v, cx, |t| {
                let b = &t.editor.as_ref().unwrap().buffer;
                b.row(b.head)
            }),
            expected,
            "{key}"
        );
    }
    settings_click(cx, "settings-button");
    settings_click(cx, "bind-ctrl-j");
    cx.simulate_keystrokes("alt-j");
    settings_click(cx, "bind-ctrl-k");
    cx.simulate_keystrokes("alt-k");
    settings_click(cx, "save-settings");
    let saved = Preferences::read(Some(dir.join("prefs.json")));
    assert_eq!(saved.stroke("ctrl-j"), "alt-j");
    assert_eq!(saved.stroke("ctrl-k"), "alt-k");
    for (key, expected) in [
        ("alt-k", 0),
        ("alt-j", row_100),
        ("alt-g", row_100),
        ("alt-k", 0),
        ("ctrl-j", 0),
        ("alt-j", row_100),
    ] {
        cx.simulate_keystrokes(key);
        assert_eq!(
            with_tab(&v, cx, |t| {
                let b = &t.editor.as_ref().unwrap().buffer;
                b.row(b.head)
            }),
            expected,
            "{key}"
        );
    }
    settings_click(cx, "settings-button");
    settings_click(cx, "reset-keys");
    settings_click(cx, "save-settings");
    let reset = Preferences::read(Some(dir.join("prefs.json")));
    assert_eq!(reset.stroke("ctrl-j"), "ctrl-j");
    assert_eq!(reset.stroke("ctrl-k"), "ctrl-k");
    v.update(cx, |v, cx| v.zoom_by(100, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("g g ctrl-f");
    let row_200 = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        ed.buffer.row(ed.buffer.head)
    });
    assert!(
        row_200 < row_100,
        "200% zoom Ctrl+F must advance fewer lines than 100% (100%={row_100}, 200%={row_200})"
    );
}

#[test]
fn utf8_bom_on_line_zero_keeps_tables_tasks_headings_and_code_editable() {
    let dir = TempDir::new("bom-line0");

    // Table on line 0 with UTF-8 BOM.
    let table = dir.join("table.md");
    std::fs::write(&table, "\u{feff}| A | B |\n| --- | --- |\n| 1 | 2 |").unwrap();
    let (v, cx) = open(vec![load(table)]);
    let col_b = text_point(&v, cx, &[0, 0, 1], 0);
    cx.simulate_click(col_b, Default::default());
    cx.simulate_input("X");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "\u{feff}| A | XB |\n| --- | --- |\n| 1 | 2 |"
    );

    // Task checkbox on line 0 with UTF-8 BOM.
    let task = dir.join("task.md");
    std::fs::write(&task, "\u{feff}- [ ] first\n").unwrap();
    let (v, cx) = open(vec![load(task.clone())]);
    let mut p = text_point(&v, cx, &[0, 0, 0], 0);
    p.x -= px(16.);
    cx.simulate_click(p, Default::default());
    cx.dispatch_action(Save);
    assert_eq!(
        std::fs::read_to_string(task).unwrap(),
        "\u{feff}- [x] first\n"
    );

    // Fenced code on line 0 with UTF-8 BOM.
    let code = dir.join("code.md");
    std::fs::write(&code, "\u{feff}```rust\nlet x = 1;\n```").unwrap();
    let (v, cx) = open(vec![load(code)]);
    let p = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().unwrap().code.is_some()));

    // Heading on line 0 with UTF-8 BOM keeps heading style in Live Preview.
    let heading = dir.join("heading.md");
    std::fs::write(&heading, "\u{feff}# Title").unwrap();
    let (v, cx) = open(vec![load(heading)]);
    let p = text_point(&v, cx, &[0], 2);
    cx.simulate_click(p, Default::default());
    assert_eq!(with_tab(&v, cx, |t| t.live_row().unwrap().heading), Some(1));
}

#[test]
fn copy_and_select_all_actions_work_in_source_and_crlf_quote_bar_stays_on_its_line() {
    let dir = TempDir::new("source-edit-menu");
    let path = dir.join("note.md");
    std::fs::write(&path, "Alpha beta\nGamma").unwrap();
    let (v, cx) = open(vec![load(path)]);

    // #18: Edit -> Select All and Edit -> Copy actions work in Source mode.
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editing()));
    cx.dispatch_action(SelectAll);
    cx.dispatch_action(CopySelection);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("Alpha beta\nGamma")
    );

    // #18: request_quit returns false and arms confirm_close when a tab is dirty.
    cx.simulate_input("changed");
    let may_quit = v.update(cx, |v, cx| v.request_quit(cx));
    assert!(!may_quit);
    assert!(with_tab(&v, cx, |t| {
        t.confirm_close == Some(CloseRequest::Quit)
    }));

    // #30: CRLF blockquote accent bar end index stays on line 0 (does not bleed into line 1).
    let raw = "> > inner\r\n> outer";
    let display = super::inline::DisplayText::new(raw, &[], Some(13..13), 0);
    assert!(display.bars.len() >= 2);
    let inner_bar = display.bars[1];
    assert!(
        !display.text[inner_bar.0..inner_bar.1].contains('\n'),
        "CRLF inner blockquote bar must stop before the next line: bar={inner_bar:?}, text={:?}",
        display.text
    );
}

fn vim_preview_doc(text: &str) -> (Entity<Viewer>, &'static mut VisualTestContext, TempDir) {
    let dir = TempDir::new("vim-preview");
    let path = dir.join("note.md");
    std::fs::write(&path, text).unwrap();
    let (v, cx) = open(vec![load(path)]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")))
    });
    settings_click(cx, "settings-button");
    settings_click(cx, "vim");
    settings_click(cx, "save-settings");
    (v, cx, dir)
}

#[test]
fn vim_modal_protects_document_from_editing_shortcuts() {
    for keys in [
        "e ctrl-backspace ctrl-delete ctrl-i alt-backspace ctrl-alt-i",
        "e v ctrl-i ctrl-delete",
        "e shift-; s ctrl-home ctrl-backspace ctrl-i ctrl-x alt-left",
    ] {
        let (v, cx, _dir) = vim_preview_doc("hello world");
        cx.simulate_keystrokes(keys);
        assert_eq!(buffer_text(&v, cx), "hello world", "{keys}");
        assert_eq!(
            with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
            4,
            "{keys}"
        );
    }

    // Swapping Vim page down (`ctrl-j`) onto `ctrl-k` must still page down.
    let lines = (0..60)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (v, cx, _dir) = vim_preview_doc(&lines);
    cx.simulate_keystrokes("ctrl-e");
    settings_click(cx, "settings-button");
    settings_click(cx, "bind-ctrl-k");
    cx.simulate_keystrokes("alt-k");
    settings_click(cx, "bind-ctrl-j");
    cx.simulate_keystrokes("ctrl-k");
    settings_click(cx, "save-settings");
    cx.simulate_keystrokes("g g ctrl-k");
    assert!(
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            b.row(b.head) > 0
        }),
        "ctrl-j remapped to ctrl-k must still page down in Vim Normal mode"
    );
}

#[test]
fn vim_modal_visual_ex() {
    let (v, cx, _dir) = vim_preview_doc("hello\nworld");
    cx.simulate_keystrokes("shift-v shift-; w enter");
    assert!(!with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));
    cx.simulate_keystrokes("shift-v shift-; y enter");
    assert_eq!(clipboard(cx).as_deref(), Some("hello"));
    cx.simulate_keystrokes("i");
    cx.simulate_input("!");
    cx.simulate_keystrokes("escape shift-v shift-; q enter escape");
    assert!(!with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));
    assert!(with_tab(&v, cx, |t| t.dirty()));
}

#[test]
fn vim_modal_visual_column() {
    for keys in ["w ctrl-v j j d", "w ctrl-v 1 j 1 j d"] {
        let (v, cx, _dir) = vim_preview_doc("foo bar\n\nbaz qux");
        cx.simulate_keystrokes("ctrl-e");
        cx.simulate_keystrokes(keys);
        assert_eq!(buffer_text(&v, cx), "foo ar\n\nbaz ux", "{keys}");
    }
}

#[test]
fn vim_modal_dot_after_preview_click() {
    let (v, cx, _dir) = vim_preview_doc("first\n\nsecond");
    cx.simulate_keystrokes("i");
    cx.simulate_input("A");
    let p = text_point(&v, cx, &[1], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_input("B");
    cx.simulate_keystrokes("escape .");
    assert_eq!(buffer_text(&v, cx), "Afirst\n\nBBsecond");
}

#[test]
fn vim_modal_dot_after_cell_tab() {
    let (v, cx, _dir) = vim_preview_doc("| foo | bar |\n| --- | --- |\n| 1 | 2 |");
    cx.simulate_keystrokes("i tab");
    cx.simulate_input("X");
    cx.simulate_keystrokes("escape");
    let p = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes(".");
    assert_eq!(
        buffer_text(&v, cx),
        "| foo | X |\n| --- | --- |\n| X1 | 2 |"
    );

    // Shift+Enter inserts `<br>` inside the cell and must remain part of `.` repeat.
    let (v, cx, _dir) = vim_preview_doc("| foo | bar |\n| --- | --- |\n| 1 | 2 |");
    cx.simulate_keystrokes("i");
    cx.simulate_input("a");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("b");
    cx.simulate_keystrokes("escape");
    let p = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes(".");
    assert_eq!(
        buffer_text(&v, cx),
        "| a<br>bfoo | bar |\n| --- | --- |\n| a<br>b1 | 2 |"
    );

    // Undoing an edit after cell Tab must not leak the restored cell text into `.`.
    let (v, cx, _dir) = vim_preview_doc("| foo | bar |\n| --- | --- |\n| 1 | 2 |");
    cx.simulate_keystrokes("i tab");
    cx.simulate_input("X");
    cx.simulate_keystrokes("ctrl-z escape");
    let p = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes(".");
    assert_eq!(
        buffer_text(&v, cx),
        "| foo | bar |\n| --- | --- |\n| 1 | 2 |"
    );
}

#[test]
fn vim_preview_visual_keeps_formatting_and_edits_columns() {
    let (v, cx, _dir) = vim_preview_doc("one two\nabc\nxyz\n\n# Heading");
    cx.simulate_keystrokes("ctrl-v j l");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_keystrokes("shift-u");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "ONe two\nABc\nxyz\n\n# Heading"
    );
    cx.simulate_keystrokes("g v escape v escape shift-v");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
}

#[test]
fn vim_preview_wrapped_cell_clamps_to_shorter_visual_line() {
    let words = (2..45).map(|n| "m".repeat(n)).collect::<Vec<_>>().join(" ");
    let source = format!("| A | B |\n| --- | --- |\n| {words} | x |\n| Next | y |");
    let (v, cx, _dir) = vim_preview_doc(&source);
    let cell = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell, Default::default());
    // Find actual wrap points instead of assuming a particular font width.
    let lines = with_tab(&v, cx, |t| {
        let l = t.live().unwrap();
        let mut lines = Vec::new();
        for at in l.range.clone() {
            let caret = l.caret_bounds(at).unwrap();
            if lines
                .last()
                .is_some_and(|(_, last): &(_, Bounds<Pixels>)| last.top() == caret.top())
            {
                lines.pop();
            }
            lines.push((at, caret));
        }
        lines
    });
    for (key, from, to) in [("k", 1, 0), ("j", 0, 1)] {
        let pair = lines
            .windows(2)
            .find(|pair| pair[from].1.left() > pair[to].1.left() + px(20.))
            .expect("expected adjacent lines of different widths");
        v.update(cx, |v, cx| {
            v.editor().unwrap().buffer.goto(pair[from].0, false);
            cx.notify();
        });
        cx.simulate_keystrokes(key);
        with_tab(&v, cx, |t| {
            let live = t.live().unwrap();
            assert_eq!(live.cell.unwrap().row, 1);
            let head = t.editor.as_ref().unwrap().buffer.head;
            assert_eq!(
                live.caret_bounds(head).unwrap().top(),
                pair[to].1.top(),
                "{key}"
            );
        });
    }
}

#[test]
fn vim_preview_wrapped_cell_uses_visual_lines_after_layout() {
    let source = format!(
        "| Header | B |\n| --- | --- |\n| {} | x |\n| Next | y |",
        "word ".repeat(60)
    );
    let (v, cx, _dir) = vim_preview_doc(&source);
    let cell = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell, Default::default());
    cx.run_until_parked();
    let start = with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    cx.simulate_keystrokes("j");
    with_tab(&v, cx, |t| {
        let live = t.live().unwrap();
        assert_eq!(live.cell.unwrap().row, 1);
        let head = t.editor.as_ref().unwrap().buffer.head;
        assert!(head > start && head < live.range.end);
        assert!(live.caret_bounds(head).unwrap().top() > live.caret_bounds(start).unwrap().top());
    });
    cx.simulate_keystrokes("k");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        start
    );
}

#[test]
fn vim_fence_word_edges_keep_body_endpoints_and_stop_at_eof() {
    for src in ["```rust\nfoo bar\n```", "```rust\nfoo bar"] {
        let (v, cx, _dir) = vim_preview_doc(src);
        cx.simulate_keystrokes("b");
        with_tab(&v, cx, |t| {
            let live = t.live().unwrap();
            let b = &t.editor.as_ref().unwrap().buffer;
            assert_eq!(b.head, src.find("foo").unwrap());
            assert_eq!(live.word_edge(b, live.range.start), None);
            assert_eq!(live.word_edge(b, live.range.end), None);
            assert_eq!(live.word_edge(b, live.range.start - 1), Some(0));
            let after = live.word_edge(b, live.range.end + 1);
            assert_eq!(after, src.ends_with("```").then_some(src.len()));
        });
        cx.simulate_keystrokes("w b");
        assert_eq!(
            with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
            src.find("foo").unwrap()
        );
    }
}

#[test]
fn preview_word_fence_boundaries() {
    let src = "```rust\nfoo\n```\n```python\nbar\n```";
    for (keys, dest) in [
        ("i ctrl-left", "foo"),
        ("i ctrl-shift-left", "foo"),
        ("w", "bar"),
        ("shift-w", "bar"),
        ("w b", "foo"),
        ("shift-w shift-b", "foo"),
        ("e e", "r\n```"),
        ("shift-e shift-e", "r\n```"),
    ] {
        let (v, cx, _dir) = vim_preview_doc(src);
        cx.simulate_keystrokes(keys);
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            assert_eq!(b.head, src.find(dest).unwrap(), "{keys}");
            assert!(b.selection().is_empty(), "{keys}");
        });
    }
}

#[test]
fn preview_fence_to_heading() {
    for (keys, dest) in [
        ("w", "Título"),
        ("shift-w", "Título"),
        ("e e", "o"),
        ("shift-e shift-e", "o"),
    ] {
        let src = "```rust\nfoo\n```\n\n# Título";
        let (v, cx, _dir) = vim_preview_doc(src);
        cx.simulate_keystrokes(keys);
        assert_eq!(
            with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
            src.rfind(dest).unwrap(),
            "{keys}"
        );
    }
}

#[test]
fn preview_fence_words() {
    let src = "Hello world\n\n```rust\nfoo\n```\n\nafter";
    for (keys, dest) in [
        ("w", "after"),
        ("shift-w", "after"),
        ("e e", "r"),
        ("shift-e shift-e", "r"),
        ("b", "world"),
        ("shift-b", "world"),
        ("i ctrl-left", "world"),
        ("i ctrl-shift-left", "world"),
    ] {
        let (v, cx, _dir) = vim_preview_doc(src);
        let start = src.find("foo").unwrap();
        v.update(cx, |v, cx| {
            let t = v.tabs.active_mut().unwrap();
            assert!(t.ensure_editor());
            t.activate(start, true);
            cx.notify();
        });
        cx.simulate_keystrokes(keys);
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            assert_eq!(b.head, src.rfind(dest).unwrap(), "{keys}");
            if keys == "i ctrl-shift-left" {
                assert_eq!(b.anchor, start);
            }
            assert_eq!(b.text, src);
        });
    }
}

#[test]
fn vim_preview_words_traverse_cells() {
    let (v, cx, _dir) = vim_preview_doc("| one two | three |\n| --- | --- |\n| four | five |");
    cx.simulate_keystrokes("w w");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_keystrokes("i");
    cx.simulate_input("!");
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .buffer
        .text
        .contains("!three")));
}

#[test]
fn vim_preview_repeated_nested_list_click_edits_clicked_line() {
    let (v, cx, _dir) = vim_preview_doc("- same\n  - same\n  - same\n- end");
    let p = text_point(&v, cx, &[0, 0, 1, 1, 0], 1);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("i");
    cx.simulate_input("!");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "- same\n  - same\n  - s!ame\n- end"
    );
}

#[test]
fn vim_preview_nested_gutter_tracks_source_jumps() {
    let (v, cx, _dir) = vim_preview_doc("- parent\n  - first\n  - second\n- last");
    cx.simulate_keystrokes("2 j");
    with_tab(&v, cx, |t| {
        let b = &t.editor.as_ref().unwrap().buffer;
        assert_eq!(b.row(b.head), 2);
        assert_eq!(
            t.list_lines(0)
                .iter()
                .map(|(_, row)| vim::number(*row, b.row(b.head)))
                .collect::<Vec<_>>(),
            [2, 1, 3]
        );
    });
}

#[test]
fn vim_preview_block_highlights_only_selected_columns() {
    let (v, cx, _dir) = vim_preview_doc("abcd\néfgh\n\nijkl");
    cx.simulate_keystrokes("ctrl-v j l");
    with_tab(&v, cx, |t| {
        let theme = Theme::dark();
        let runs = t.live_row().unwrap().highlights(theme);
        assert_eq!(
            runs.into_iter()
                .filter(|(_, s)| s.background_color == Some(theme.selection))
                .map(|(r, _)| r)
                .collect::<Vec<_>>(),
            [0..2, 5..8]
        );
    });
    cx.simulate_keystrokes("2 j");
    cx.update(|_, cx| {
        assert_eq!(
            v.read(cx).visual_ranges(0, &selection::Key(vec![0])),
            [0..2, 5..8]
        )
    });
}

#[test]
fn vim_preview_words_land_inside_visible_text() {
    let (v, cx, _dir) = vim_preview_doc("one **two** three\n\n- four\n- five");
    cx.simulate_keystrokes("w i");
    cx.simulate_input("!");
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .buffer
        .text
        .starts_with("one **!two**")));
    cx.simulate_keystrokes("escape w w w");
    with_tab(&v, cx, |t| {
        let b = &t.editor.as_ref().unwrap().buffer;
        assert!(b.text[b.head..].starts_with("four"));
    });
}

#[test]
fn vim_preview_visual_keeps_inline_delimiters_hidden() {
    let (v, cx, _dir) = vim_preview_doc("one **two**");
    cx.simulate_keystrokes("w ctrl-v l");
    with_tab(&v, cx, |t| {
        assert_eq!(t.live_row().unwrap().text.as_ref(), "one two ")
    });
}

#[test]
fn vim_preview_word_never_materializes_missing_cells() {
    let text = "| one | two |\n| --- | --- |\n| three |\n| four | five |";
    let (v, cx, _dir) = vim_preview_doc(text);
    cx.simulate_keystrokes("w w w");
    with_tab(&v, cx, |t| {
        let b = &t.editor.as_ref().unwrap().buffer;
        assert_eq!(b.text, text);
        assert!(b.text[b.head..].starts_with("four"));
    });
}

#[test]
fn wrapped_list_item_click_and_drag_edit_continuation_line() {
    let dir = TempDir::new("wrapped-list");
    let path = dir.join("list.md");
    std::fs::write(&path, "- First line\n  second line\n").unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Click inside "second" on line 1 (visible text is "First line second line").
    let click = text_point(&v, cx, &[0, 0, 0], "First line sec".len());
    cx.simulate_click(click, Default::default());
    cx.simulate_input("X");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "- First line\n  secXond line\n"
    );

    // Exit live editing, drag-select "secXond" on line 1, and replace it.
    cx.simulate_keystrokes("escape");
    let start = text_point(&v, cx, &[0, 0, 0], "First line ".len());
    let end = text_point(&v, cx, &[0, 0, 0], "First line secXond".len());
    drag(cx, start, end);
    cx.simulate_input("updated");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.text.clone()),
        "- First line\n  updated line\n"
    );
}

#[test]
fn nested_list_lines_skip_fenced_code_and_include_quoted_items() {
    let (v, cx, _dir) = vim_preview_doc(
        "- Parent\n  ```\n\n  foo\n  - fake\n  ```\n  ~~~a`b\n  - tilde-fake\n  ~~~\n  `inline\n  - Real\n\n- Outer\n  > - Quoted\n  - After\n",
    );
    // Click on "Real" (block 0, item 0, block 4 = nested list, item 0, block 0).
    let real = text_point(&v, cx, &[0, 0, 4, 0, 0], 1);
    cx.simulate_click(real, Default::default());
    with_tab(&v, cx, |t| {
        assert_eq!(
            t.list_lines(0)
                .into_iter()
                .map(|(_, row)| row)
                .collect::<Vec<_>>(),
            [0, 10]
        );
        assert_eq!(
            t.list_lines(1)
                .into_iter()
                .map(|(_, row)| row)
                .collect::<Vec<_>>(),
            [12, 13, 14]
        );
    });
    cx.simulate_keystrokes("i");
    cx.simulate_input("!");
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .buffer
        .text
        .contains("  - R!eal")));
}

#[test]
fn vim_preview_table_destructive_normal_opens_source_and_cell_motions_align() {
    let (v, cx, _dir) = vim_preview_doc(
        "| one | **two** | three |\n| --- | --- | --- |\n| a | b | c |\n\nplain text",
    );
    // `e` from end of `one` crosses into `**two**` and lands on visible `o`, not `t` or `*`.
    cx.simulate_keystrokes("e e");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    with_tab(&v, cx, |t| {
        let b = &t.editor.as_ref().unwrap().buffer;
        assert!(
            b.text[b.head..].starts_with("o**"),
            "expected caret on `o` of `**two**`, got {:?}",
            &b.text[b.head..]
        );
    });
    // `w` into `three`, then `b` back into `**two**` lands on visible `t`, not closing `**`.
    cx.simulate_keystrokes("w b");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    with_tab(&v, cx, |t| {
        let b = &t.editor.as_ref().unwrap().buffer;
        assert!(
            b.text[b.head..].starts_with("two**"),
            "expected caret on `t` of `**two**`, got {:?}",
            &b.text[b.head..]
        );
    });
    // Visual commands inside a table cell stay in Preview.
    cx.simulate_keystrokes("v y");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    // Normal-mode edits on a non-table paragraph also stay in Preview.
    cx.simulate_keystrokes("shift-g x");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    // Destructive line-scoped Normal command (`D`) inside a cell toggles to Source instead
    // of silently deleting pipes in Preview.
    cx.simulate_keystrokes("g g shift-d");
    assert!(with_tab(&v, cx, |t| t.editing()));
}

#[test]
fn vim_preview_visual_ranges_align_with_bom_footnotes_quotes_and_hashtags() {
    let (v, cx, _dir) = vim_preview_doc(
        "\u{feff}#  Title\n\n#hashtag\n\n> - quoted\n\n[^1]:   note\n\n- parent\n  - child\n  - leaf",
    );
    // Select only the child line (`  - child`) and verify `parent`'s text_range stops before it.
    cx.simulate_keystrokes("g g 9 j shift-v");
    cx.update(|_, cx| {
        let viewer = v.read(cx);
        assert!(
            viewer
                .visual_ranges(4, &selection::Key(vec![4, 0, 0]))
                .is_empty(),
            "parent list item range must not spill into nested child line"
        );
        let child = 0.."child".len();
        assert_eq!(
            viewer.visual_ranges(4, &selection::Key(vec![4, 0, 1, 0, 0])),
            std::slice::from_ref(&child)
        );
    });
    cx.simulate_keystrokes("escape g g shift-v shift-g");
    cx.update(|_, cx| {
        let viewer = v.read(cx);
        for (ix, key, expected) in [
            (0, vec![0], "Title"),
            (1, vec![1], "#hashtag"),
            (2, vec![2, 0, 0, 0], "quoted"),
            (3, vec![3, 0], "note"),
        ] {
            let range = 0..expected.len();
            assert_eq!(
                viewer.visual_ranges(ix, &selection::Key(key)),
                std::slice::from_ref(&range),
                "row {ix} ({expected})"
            );
        }
    });
}

#[test]
fn graphics_follow_document_zoom() {
    for source in [
        "$$\nx^2 + y^2\n$$\n",
        "```mermaid\ngraph LR\nA --> B\n```\n",
    ] {
        let dir = TempDir::new("graphic-zoom");
        let path = dir.join("zoom.md");
        std::fs::write(&path, source).unwrap();
        let (v, cx) = open(vec![load(path)]);
        let width = |cx: &mut VisualTestContext| {
            f32::from(cx.debug_bounds("graphic-frame").unwrap().size.width)
        };
        let bytes = cx.update(|_, cx| graphics::cache_bytes(cx));
        let original = width(cx);
        assert!(original > 0.);
        for (delta, ratio) in [(50, 1.5), (-50, 1.), (-50, 0.5), (50, 1.)] {
            v.update(cx, |v, cx| v.zoom_by(delta, cx));
            cx.run_until_parked();
            if ratio > 1. {
                // The original raster stays cached alongside a sharper, larger one.
                assert!(cx.update(|_, cx| graphics::cache_bytes(cx)) > 2 * bytes);
            }
            let actual = width(cx);
            assert!(
                (actual - original * ratio).abs() < 2.,
                "{source} {ratio}: {actual} from {original}"
            );
            assert!(!with_tab(&v, cx, |t| t.editing()));
        }
    }
}

#[test]
fn tab_path_appears_after_one_second_and_hides_on_leave() {
    let name = "informe-mensual-resultados-enero.md";
    let (_v, cx) = open_docs(&[name, "other.md"]);
    let hover = |cx: &mut VisualTestContext, id| {
        let center = cx.debug_bounds(id).unwrap().center();
        cx.simulate_mouse_move(center, None, Default::default());
        cx.run_until_parked();
    };
    let wait = |cx: &mut VisualTestContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    hover(cx, "tab-0");
    wait(cx, 500);
    wait(cx, 499);
    assert!(cx.debug_bounds("tab-path").is_none());
    wait(cx, 1);
    assert!(cx.debug_bounds("tab-path").is_some());
    hover(cx, "tab-1");
    assert!(cx.debug_bounds("tab-path").is_none());
    wait(cx, 500);
    hover(cx, "tab-0");
    wait(cx, 500);
    assert!(cx.debug_bounds("tab-path").is_none());
    // GPUI retains debug selectors across frames. Check drafts in a fresh window.
    let (_draft, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    hover(cx, "tab-0");
    wait(cx, 500);
    wait(cx, 500);
    assert!(cx.debug_bounds("tab-path").is_none());
}

#[test]
fn long_tab_path_wraps_inside_a_narrow_window() {
    let name = format!("{}.md", "long-directory/".repeat(10));
    let (_viewer, cx) = open_docs(&[&name, "b.md"]);
    cx.simulate_resize(size(px(360.), px(400.)));
    cx.run_until_parked();
    let tab = cx.debug_bounds("tab-0").unwrap();
    cx.simulate_mouse_move(point(px(20.), tab.center().y), None, Default::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
    }
    let hint = cx.debug_bounds("tab-path").unwrap();
    assert_eq!(hint.size.width, px(344.), "{hint:?}");
    assert!(hint.size.height > px(36.), "{hint:?}");
}

#[test]
fn settings_menus_intercept_outside_clicks_and_scroll() {
    let (v, cx) = open_docs(&["a.md"]);
    for id in ["theme-select", "toast-select", "ui-font", "mono-font"] {
        cx.dispatch_action(Settings);
        settings_click(cx, id);
        settings_click(cx, "cancel-settings");
        assert!(cx.update(|_, cx| v.read(cx).panel.is_some()));
        settings_click(cx, id);
        let position = cx.debug_bounds("settings-version").unwrap().center();
        cx.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(-180.))),
            ..Default::default()
        });
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
    }
}

#[test]
fn font_menu_stays_above_low_trigger_in_short_window() {
    let (v, cx) = open_docs(&["a.md"]);
    cx.simulate_resize(size(px(600.), px(400.)));
    cx.dispatch_action(Settings);
    settings_click(cx, "mono-font");
    let trigger = cx.debug_bounds("mono-font").unwrap();
    let menu = cx.debug_bounds("font-menu").unwrap();
    assert_eq!(menu.bottom(), trigger.top());
    assert!(menu.top() >= px(0.));
    cx.simulate_resize(size(px(320.), px(240.)));
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
}

#[test]
fn cancel_pdf_and_font_picker_keep_preview_lazy() {
    let (v, cx) = open_docs(&["a.md"]);
    cx.update(|_, cx| export::set_test_helper(cx, Some(PathBuf::from("mdeditor-pdf"))));
    settings_click(cx, "export-pdf");
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    cx.dispatch_action(Settings);
    for id in ["mono-font", "ui-font"] {
        let font = cx.debug_bounds(id).unwrap();
        let theme = cx.debug_bounds("theme-select").unwrap();
        assert_eq!(font.size, theme.size);
        assert_eq!(font.left(), theme.left());
        settings_click(cx, id);
        let menu = cx.debug_bounds("font-menu").unwrap();
        assert_eq!(menu.top(), font.bottom());
        assert_eq!(menu.right(), font.right());
        assert_eq!(cx.debug_bounds("theme-select"), Some(theme));
        settings_click(cx, id);
        settings_click(cx, id);
        cx.simulate_keystrokes("a space b backspace escape");
        assert!(cx.update(|_, cx| v.read(cx).panel.is_some()));
        assert!(cx.debug_bounds("settings-panel").is_some());
    }
    settings_click(cx, "ui-font");
    settings_click(cx, "settings-version");
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|_, cx| v.read(cx).panel.is_none()));
    cx.dispatch_action(Settings);
    settings_click(cx, "cancel-settings");
    assert!(with_tab(&v, cx, |tab| tab.editor.is_none() && tab.warning.is_none()));
}

#[test]
fn missing_pdf_helper_fails_before_opening_save_dialog() {
    let (v, cx) = open_docs(&["a.md"]);
    cx.update(|_, cx| export::set_test_helper(cx, None));
    settings_click(cx, "export-pdf");
    cx.run_until_parked();
    assert!(with_tab(&v, cx, |tab| {
        tab.editor.is_none()
            && tab
                .warning
                .as_ref()
                .is_some_and(|msg| msg.contains("Install mdeditor-pdf"))
    }));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cx.simulate_new_path_selection(|_| None);
        }))
        .is_err()
    );
}

#[test]
fn toolbar_only_offers_pdf_when_a_document_and_space_are_available() {
    let (_, cx) = open(vec![]);
    assert!(cx.debug_bounds("export-pdf").is_none());
    cx.dispatch_action(NewFile);
    for (width, visible) in [(459., false), (460., true)] {
        cx.simulate_resize(size(px(width), px(500.)));
        assert!(cx.debug_bounds("insert-image").is_none());
        assert_eq!(cx.debug_bounds("export-pdf").is_some(), visible);
    }
}

#[test]
fn pdf_error_stays_with_the_original_unsaved_tab() {
    let dir = TempDir::new("pdf-dialog");
    let (v, cx) = open(vec![]);
    cx.update(|_, cx| export::set_test_helper(cx, Some(PathBuf::from("mdeditor-pdf"))));
    cx.dispatch_action(NewFile);
    cx.simulate_input("first draft");
    settings_click(cx, "export-pdf");
    cx.dispatch_action(NewFile);
    cx.simulate_input("second draft");
    let source = dir.join("note.md");
    std::fs::write(&source, "untouched").unwrap();
    cx.simulate_new_path_selection(|_| Some(source.clone()));
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.update(|_, cx| v.read(cx).tabs.iter().any(|tab| tab.warning.is_some())) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(with_tab(&v, cx, |tab| tab.warning.is_none() && tab.dirty()));
    cx.dispatch_action(PrevTab);
    assert!(with_tab(&v, cx, |tab| tab
        .warning
        .as_ref()
        .is_some_and(|s| s.contains(".pdf"))
        && tab.dirty()));
    assert_eq!(std::fs::read_to_string(source).unwrap(), "untouched");
}

#[test]
fn zoom_invalidates_inactive_code_widths_only_when_changed() {
    let dir = TempDir::new("cached-width");
    let code = format!("```\n{}```", "example\n".repeat(90));
    let (v, cx) = open(vec![(dir.join("code.md"), parsed(&code))]);
    v.update(cx, |v, _| {
        v.prefs = Preferences::read(Some(dir.join("prefs.json")))
    });
    let cache = with_tab(&v, cx, |tab| tab.code_scroll.clone());
    assert!(!cache.borrow().is_empty());
    cx.dispatch_action(NewFile);
    cx.dispatch_action(Settings);
    settings_click(cx, "save-settings");
    assert!(!cache.borrow().is_empty());
    cx.dispatch_action(Settings);
    settings_click(cx, "zoom-in");
    settings_click(cx, "save-settings");
    assert!(cache.borrow().is_empty());
}

#[test]
#[ignore = "requires mdeditor-pdf on PATH"]
fn export_unsaved_draft_with_standalone_helper() {
    let dir = TempDir::new("standalone-pdf");
    let (v, cx) = open(vec![]);
    cx.dispatch_action(NewFile);
    cx.simulate_input("# Unsaved Bogotá");
    let pdf = dir.join("draft.pdf");
    settings_click(cx, "export-pdf");
    cx.simulate_new_path_selection(|_| Some(pdf.clone()));
    for _ in 0..1000 {
        cx.run_until_parked();
        if cx.debug_bounds("pdf-toast").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    with_tab(&v, cx, |tab| {
        assert!(tab.warning.is_none());
        assert!(tab.dirty());
        assert_eq!(tab.editor.as_ref().unwrap().buffer.text, "# Unsaved Bogotá");
    });
    assert!(cx.debug_bounds("pdf-toast").is_some());
    assert!(std::fs::read(pdf).unwrap().starts_with(b"%PDF-"));
}

#[test]
fn changing_ui_font_rerenders_mermaid_but_reuses_math_cache() {
    let dir = TempDir::new("mermaid-ui-font");
    let path = dir.join("doc.md");
    std::fs::write(
        &path,
        "$$\nx^2 + y^2\n$$\n\n```mermaid\ngraph LR\nA --> B\n```\n",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);
    let stats = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (
                graphics::cache_stats(cx, graphics::Kind::Math),
                graphics::cache_stats(cx, graphics::Kind::Mermaid),
            )
        })
    };
    assert_eq!(stats(cx), ((1, 0, 0), (1, 0, 0)));

    v.update(cx, |v, cx| {
        v.fonts.ui = "Different UI Font".into();
        cx.notify();
    });
    for _ in 0..200 {
        cx.run_until_parked();
        if stats(cx).1.0 == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stats(cx), ((1, 0, 0), (2, 0, 0)));
}

#[test]
fn image_completion_in_preview_and_source() {
    let dir = TempDir::new("image-path");
    std::fs::create_dir(dir.join("art")).unwrap();
    for name in ["art/a.png", "art/b.jpg", "z.png"] {
        std::fs::write(dir.join(name), []).unwrap();
    }
    for source in [false, true] {
        let doc = dir.join("doc.md");
        std::fs::write(&doc, "").unwrap();
        let (v, cx) = open(vec![load(doc)]);
        if source {
            cx.dispatch_action(ToggleEdit);
        }
        let text = |cx: &mut VisualTestContext| buffer_text(&v, cx);
        cx.simulate_input("![test]");
        cx.simulate_keystrokes("(");
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(text(cx), "![test](art/)");
        assert!(cx.debug_bounds("image-completions").is_some());
        cx.simulate_keystrokes("up down down enter");
        assert_eq!(text(cx), "![test](art/b.jpg)");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(text(cx), "![test](art/)");
        cx.simulate_input("a");
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.simulate_input("b");
        assert_eq!(text(cx), "![test](art/ab)");
    }
}

fn image_source_doc(doc: &str) -> (Entity<Viewer>, &'static mut VisualTestContext, TempDir) {
    let dir = TempDir::new("completion");
    std::fs::write(dir.join("img.png"), []).unwrap();
    let file = dir.join("doc.md");
    std::fs::write(&file, doc).unwrap();
    let (v, cx) = open(vec![load(file)]);
    cx.dispatch_action(ToggleEdit);
    (v, cx, dir)
}

fn start_image(cx: &mut VisualTestContext) {
    cx.simulate_input("![test]");
    cx.simulate_keystrokes("(");
    cx.run_until_parked();
}

#[test]
fn image_completion_scroll_dismisses_before_enter() {
    let (v, cx, _dir) = image_source_doc(&format!("\n{}", "line\n".repeat(240)));
    start_image(cx);
    assert!(cx.debug_bounds("image-completions").is_some());
    touchpad(cx, -100_000., TouchPhase::Moved);
    assert!(cx.update(|_, cx| v.read(cx).completion.is_none()));
    redraw(&v, cx);
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .caret_bounds(8)
        .is_none()));
    cx.simulate_keystrokes("enter");
    assert!(buffer_text(&v, cx).starts_with("![test](\n"));
}

#[test]
fn image_completion_replaces_suffix_and_preserves_title() {
    let (v, cx, _dir) = image_source_doc(r#"![test](old.png "title") more"#);
    with_tab(&v, cx, |t| {
        t.editor
            .as_mut()
            .unwrap()
            .buffer
            .goto("![test](".len(), false)
    });
    cx.simulate_keystrokes("i");
    cx.simulate_keystrokes("tab");
    assert_eq!(buffer_text(&v, cx), r#"![test](img.png "title") more"#);
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(buffer_text(&v, cx), r#"![test](iold.png "title") more"#);
}

#[test]
fn image_completion_ignores_inline_code() {
    for source in [true, false] {
        let (v, cx, _dir) = image_source_doc("Example: `![test]()`");
        if !source {
            cx.dispatch_action(ToggleEdit);
        }
        with_tab(&v, cx, |t| {
            t.editor
                .as_mut()
                .unwrap()
                .buffer
                .goto("Example: `![test](".len(), false)
        });
        cx.simulate_keystrokes("i");
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-completions").is_none());
        cx.simulate_keystrokes("enter");
        assert_eq!(buffer_text(&v, cx), "Example: `![test](i\n)`");
    }
}

#[test]
fn image_completion_ignores_source_code() {
    let (v, cx, _dir) = image_source_doc("```text\n\n```");
    cx.simulate_keystrokes("down");
    start_image(cx);
    cx.simulate_keystrokes("enter");
    assert!(buffer_text(&v, cx).contains("![test](\n"));
}

#[test]
fn image_completion_dismisses_when_switching_tabs() {
    let (v, cx, _dir) = image_source_doc("");
    cx.dispatch_action(NewFile);
    cx.dispatch_action(SelectTab(0));
    start_image(cx);
    assert!(cx.debug_bounds("image-completions").is_some());
    cx.dispatch_action(NextTab);
    cx.dispatch_action(PrevTab);
    cx.simulate_keystrokes("enter");
    assert_eq!(buffer_text(&v, cx), "![test](\n)");
}

#[test]
fn image_completion_reuses_one_listing_until_dismissed() {
    let (v, cx, dir) = image_source_doc("");
    start_image(cx);
    assert!(cx.debug_bounds("image-completions").is_some());
    std::fs::write(dir.join("ia.png"), []).unwrap();
    cx.simulate_keystrokes("i m backspace");
    cx.simulate_keystrokes("tab");
    assert_eq!(buffer_text(&v, cx), "![test](img.png)");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(buffer_text(&v, cx), "![test](i)");
    cx.simulate_keystrokes("a");
    cx.simulate_keystrokes("tab");
    assert_eq!(buffer_text(&v, cx), "![test](ia.png)");
}

#[test]
fn image_completion_pending_scan_uses_latest_prefix() {
    let (v, cx, dir) = image_source_doc("");
    std::fs::write(dir.join("another.png"), []).unwrap();
    cx.simulate_input("![test]");
    cx.simulate_keystrokes("( i m");
    cx.simulate_keystrokes("tab");
    assert_eq!(buffer_text(&v, cx), "![test](img.png)");
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(buffer_text(&v, cx), "![test](im)");
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(buffer_text(&v, cx), "![test](img.png)");
}

#[test]
fn vertical_motion_restores_column_after_short_line() {
    let (v, cx, _dir) = image_source_doc("abcdefghij\nx\nABCDEFGHIJ");
    cx.simulate_keystrokes("right right right right right right right down down");
    cx.simulate_input("Z");
    assert!(buffer_text(&v, cx).ends_with("ABCDEFGZHIJ"));
}

#[test]
fn vim_vertical_motion_restores_column_after_short_line() {
    let (v, cx, _dir) = vim_preview_doc("abcdefghij\nx\nABCDEFGHIJ");
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("l l l l l l l j 1 j i");
    cx.simulate_input("Z");
    assert!(buffer_text(&v, cx).ends_with("ABCDEFGZHIJ"));
}

#[test]
fn source_respects_fences_and_quoted_lists() {
    let (v, cx, _dir) = image_source_doc("```txt\n  * literal\n```");
    cx.simulate_keystrokes("down end enter");
    assert_eq!(buffer_text(&v, cx), "```txt\n  * literal\n  \n```");
    let (v, cx, _dir) = image_source_doc("~~~\n    printf example\n~~~");
    cx.simulate_keystrokes("down end enter");
    assert_eq!(buffer_text(&v, cx), "~~~\n    printf example\n    \n~~~");
    let (v, cx, _dir) = image_source_doc("> - Parent\n> - Child");
    cx.simulate_keystrokes("down end tab");
    assert!(buffer_text(&v, cx).ends_with(">     - Child"));
    cx.simulate_keystrokes("shift-tab");
    assert!(buffer_text(&v, cx).ends_with("> - Child"));
}

#[test]
fn unchanged_reload_keeps_source_and_undo() {
    let (v, cx, _dir) = image_source_doc("saved");
    cx.simulate_input("new");
    cx.dispatch_action(Save);
    cx.run_until_parked();
    cx.dispatch_action(Reload);
    assert!(with_tab(&v, cx, |t| t.editing() && !t.dirty()));
    cx.simulate_keystrokes("ctrl-z ctrl-z ctrl-z");
    assert_eq!(buffer_text(&v, cx), "saved");
}

#[test]
fn vim_dot_repeats_auto_pair() {
    let (v, cx, _dir) = vim_preview_doc("first\nsecond");
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("shift-a ( escape j .");
    assert_eq!(buffer_text(&v, cx), "first()\nsecond()");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        "first()\nsecond".len()
    );
}

#[test]
fn vim_escape_dismisses_completion_and_leaves_insert() {
    let (v, cx, dir) = vim_preview_doc("");
    std::fs::write(dir.join("cat.png"), []).unwrap();
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("i");
    start_image(cx);
    cx.simulate_input("ca");
    cx.run_until_parked();
    assert!(cx.debug_bounds("image-completions").is_some());
    cx.simulate_keystrokes("escape j");
    assert_eq!(buffer_text(&v, cx), "![test](ca)");
}

#[test]
fn compact_cell_paste_protects_separator() {
    let dir = TempDir::new("compact");
    let path = dir.join("a.md");
    std::fs::write(&path, "|A|B|\n|---|---|\n|x|y|").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("\\".into()));
    cx.simulate_keystrokes("end ctrl-v");
    assert!(buffer_text(&v, cx).starts_with("|A\\ |B|"));
}

#[test]
fn preview_decodes_avif_still() {
    let dir = TempDir::new("avif");
    let path = normalize(&dir).join("red.avif");
    image::RgbImage::from_pixel(16, 16, image::Rgb([255, 0, 0]))
        .save(&path)
        .unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[16..20].copy_from_slice(b"avif");
    bytes[8..12].copy_from_slice(b"mif1");
    let compatible = path.with_file_name("compatible.avif");
    std::fs::write(&compatible, bytes).unwrap();
    let doc = dir.join("a.md");
    std::fs::write(&doc, "![red](red.avif)\n\n![red](compatible.avif)").unwrap();
    let (_v, cx) = open(vec![load(doc)]);
    cx.run_until_parked();
    assert!(matches!(
        cached_image(cx, &compatible),
        Some(Ok(([0..=8, 0..=8, 245..=255, 255], _)))
    ));
    assert!(matches!(
        cached_image(cx, &path),
        Some(Ok(([0..=8, 0..=8, 245..=255, 255], _)))
    ));
}

#[test]
fn completion_keeps_fragment_and_query() {
    let (v, cx, _dir) = image_source_doc("![test](old.png?q#anchor)");
    with_tab(&v, cx, |t| t.editor.as_mut().unwrap().buffer.goto(8, false));
    cx.simulate_keystrokes("i");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    assert_eq!(buffer_text(&v, cx), "![test](img.png?q#anchor)");
}

#[test]
fn source_anchor_uses_current_text() {
    let (v, cx, dir) = image_source_doc("# A\n\n## Destination");
    cx.simulate_input("extra\n");
    v.update(cx, |v, cx| {
        v.scroll_to_anchor(Some(&dir.join("doc.md")), "destination", cx)
    });
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        "extra\n# A\n\n".len()
    );
}

#[test]
fn dirty_reload_refreshes_images_only() {
    let dir = TempDir::new("dirty-reload");
    let image = normalize(&dir).join("pic.svg");
    std::fs::write(&image, square_svg("red")).unwrap();
    let path = dir.join("a.md");
    std::fs::write(&path, "text\n\n![test](pic.svg)").unwrap();
    let (v, cx) = open(vec![load(path)]);
    cx.run_until_parked();
    assert!(matches!(cached_image(cx, &image), Some(Ok((RED, _)))));
    cx.simulate_input("extra");
    cx.simulate_keystrokes("escape");
    std::fs::write(&image, square_svg("blue")).unwrap();
    cx.dispatch_action(Reload);
    cx.run_until_parked();
    assert!(matches!(cached_image(cx, &image), Some(Ok((BLUE, _)))));
    assert!(with_tab(&v, cx, |t| t.dirty()));
    assert!(buffer_text(&v, cx).contains("extra"));
}

#[test]
fn table_zoom_expands_columns() {
    let doc = markdown::parse_editor("| Alpha | Beta |\n| --- | --- |\n| One | Two |");
    let width = |zoom| render::table_width(&doc.blocks[0], zoom);
    assert!(width(1.5) > width(1.));
    assert!(width(1.5) < width(2.));
}

#[test]
fn source_preserves_quote_container_but_not_literal_greater_than() {
    for (prefix, expected) in [("> ", "> "), ("", "")] {
        let doc = format!("{prefix}```\n{prefix}> - literal\n{prefix}```");
        let (v, cx, _dir) = image_source_doc(&doc);
        cx.simulate_keystrokes("down end enter");
        assert_eq!(
            buffer_text(&v, cx),
            format!("{prefix}```\n{prefix}> - literal\n{expected}\n{prefix}```")
        );
    }
}

#[test]
fn source_anchor_in_quoted_list() {
    let (v, cx, _dir) = image_source_doc("> - parent\n>   ## Inside");
    v.update(cx, |v, cx| v.scroll_to_anchor(None, "inside", cx));
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        "> - parent\n>   ".len()
    );
}

#[test]
fn vim_pair_repeat_after_delete_keeps_caret_inside_pair() {
    let (v, cx, _dir) = vim_preview_doc("x\ny");
    cx.dispatch_action(ToggleEdit);
    cx.simulate_keystrokes("i delete ( escape j .");
    assert_eq!(buffer_text(&v, cx), "()\n()y");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        3
    );
}

#[test]
fn source_tab_does_not_rewrite_literal_lists_or_move_before_prefix() {
    let (v, cx, _dir) = image_source_doc("```\n> - literal\n```");
    cx.simulate_keystrokes("down end tab");
    assert_eq!(buffer_text(&v, cx), "```\n> - literal    \n```");
    let (v, cx, _dir) = image_source_doc("> - item");
    cx.simulate_keystrokes("tab");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        0
    );
}

#[test]
fn open_failure_with_no_active_tab() {
    let (v, cx) = open(vec![]);
    v.update(cx, |v, cx| v.open_failed(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("open-error").is_some());
}

#[test]
fn ime_after_fence_excludes_materialized_newline_from_marked_range() {
    let (v, cx, _dir) = image_source_doc("```text\ncode\n```");
    cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            let b = &mut v.tabs.active_mut().unwrap().editor.as_mut().unwrap().buffer;
            let end = b.text.len();
            b.goto(end, false);
            b.virtual_line = Some(super::buffer::VirtualLine::AfterFence(end));
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v,
                None,
                "a",
                Some(1..1),
                window,
                cx,
            );
            let b = &v.tabs.active().unwrap().editor.as_ref().unwrap().buffer;
            assert_eq!(b.text, "```text\ncode\n```\na");
            assert_eq!(b.marked, Some(end + 1..end + 2));
            gpui::EntityInputHandler::replace_text_in_range(v, None, "b", window, cx);
        });
    });
    assert_eq!(buffer_text(&v, cx), "```text\ncode\n```\nb");
}

#[test]
fn select_all_replaces_entire_single_block_documents() {
    for md in ["# Title", "*a* *b*", "```\nalpha\n```"] {
        let dir = TempDir::new("select-all-single");
        let path = dir.join("doc.md");
        std::fs::write(&path, md).unwrap();
        let (v, cx) = open(vec![load(path)]);
        cx.dispatch_action(SelectAll);
        cx.simulate_input("done");
        assert_eq!(buffer_text(&v, cx), "done", "source: {md:?}");
    }

    // Double-clicking a word whose endpoints match Select All must not erase
    // unselected Markdown syntax or non-text blocks like horizontal rules.
    let dir = TempDir::new("select-word-not-all");
    let path = dir.join("doc.md");
    std::fs::write(&path, "# Title\n\n---\n").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let title = text_point(&v, cx, &[0], 2);
    cx.simulate_event(MouseDownEvent {
        position: title,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.run_until_parked();
    assert_eq!(selected(&v, cx).as_deref(), Some("Title"));
    cx.simulate_input("done");
    assert_eq!(buffer_text(&v, cx), "# done\n\n---\n");

    // Dragging across the whole multi-block CRLF document still replaces it.
    let dir = TempDir::new("drag-all-crlf");
    let path = dir.join("doc.md");
    std::fs::write(&path, "First\r\nSecond\r\n\r\nLast").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let start = text_point(&v, cx, &[0], 0);
    let end = text_point(&v, cx, &[1], 4);
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    cx.simulate_input("done");
    assert_eq!(buffer_text(&v, cx), "done");
}

#[test]
fn pdf_toast_position_persists_and_dismissal_restarts() {
    let dir = TempDir::new("toast-position");
    let path = dir.join("settings.json");
    let (v, cx) = open_docs(&["document"]);
    v.update(cx, |v, cx| {
        v.prefs = Preferences::read(Some(path.clone()));
        v.finish_pdf_export(v.tabs.active().unwrap().id, Ok(()), cx);
    });
    cx.run_until_parked();
    let default = cx.debug_bounds("pdf-toast").unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    v.update(cx, |v, cx| v.show_pdf_toast(cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| v.read(cx).pdf_toast.is_some()));
    cx.executor().advance_clock(Duration::from_millis(1001));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| v.read(cx).pdf_toast.is_none()));

    for (key, left, top) in [
        ("top-left", true, true),
        ("top-right", false, true),
        ("bottom-left", true, false),
        ("bottom-right", false, false),
    ] {
        cx.dispatch_action(Settings);
        settings_click(cx, "toast-select");
        let choice = cx.debug_bounds(key).unwrap();
        settings_click(cx, key);
        assert!(cx.update(|_, cx| v.read(cx).panel.as_ref().unwrap().dropdown.is_none()));
        settings_click(cx, "toast-select");
        assert_eq!(cx.debug_bounds("selected-toast-select"), Some(choice));
        settings_click(cx, "toast-select");
        settings_click(cx, "save-settings");
        v.update(cx, |v, cx| {
            v.prefs = Preferences::read(Some(path.clone()));
            v.finish_pdf_export(v.tabs.active().unwrap().id, Ok(()), cx);
        });
        cx.run_until_parked();
        let toast = cx.debug_bounds("pdf-toast").unwrap();
        assert!(
            toast.top() > cx.debug_bounds("tab-strip").unwrap().bottom(),
            "{key}"
        );
        assert_eq!(toast.origin.x < default.origin.x, left);
        assert_eq!(toast.origin.y < default.origin.y, top);
        settings_click(cx, "pdf-toast");
        assert!(cx.update(|_, cx| v.read(cx).pdf_toast.is_none()));
    }
}

#[test]
fn nested_rule_reparses_after_backspace_and_undo() {
    for src in [
        "\u{feff}---",
        "> ***",
        "> ___",
        "> * * *",
        "> - - -",
        "> _ _ _",
        "> - ***",
        "> -\t***",
        "-\t***",
        "1.\t---",
        "> > Text\n> >\n> > ---",
        "> - Text\n>\n>   ---",
        "- Text\n\n  ---",
        "- Text\n  - Sub\n\n    > ---",
        "- Text\n\n\t> ---",
        "[^a]: ---",
        "[^a]: ***",
        "[^a]: Text\n\n    ---",
        "[^a]: Text\n\n    > ---",
    ] {
        let dir = TempDir::new("nested-quote-rule");
        let path = dir.join("nested.md");
        std::fs::write(&path, src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        v.update(cx, |v, cx| {
            let tab = v.tabs.active_mut().unwrap();
            assert!(tab.ensure_editor());
            tab.activate(src.len(), false);
            cx.notify();
        });
        for (key, expected) in [("backspace", &src[..src.len() - 1]), ("ctrl-z", src)] {
            cx.simulate_keystrokes(key);
            assert_eq!(buffer_text(&v, cx), expected);
            assert_eq!(
                with_tab(&v, cx, |t| t.doc.blocks.clone()),
                markdown::parse_editor(expected).blocks
            );
        }
    }
}

#[test]
fn preview_editing_quoted_dividers_refreshes_single_rows_and_callouts() {
    for src in ["> ---", "> > ---", "> [!NOTE]\n> First\n> ---"] {
        let dir = TempDir::new("quoted-divider");
        let path = dir.join("rule.md");
        std::fs::write(&path, src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        v.update(cx, |v, cx| {
            let tab = v.tabs.active_mut().unwrap();
            assert!(tab.ensure_editor());
            tab.activate(src.len(), false);
            cx.notify();
        });
        cx.simulate_input("x");
        let expected = format!("{src}x");
        assert_eq!(buffer_text(&v, cx), expected);
        assert_eq!(
            with_tab(&v, cx, |t| t.doc.blocks.clone()),
            markdown::parse_editor(&expected).blocks
        );
    }
}

#[test]
fn live_row_rule_overlay_tracks_divider_lines() {
    for (src, expected) in [
        ("Hello", false),
        ("---", true),
        ("\u{feff}---", true),
        ("> ---", true),
        ("> [!NOTE]\n> ---", true),
        ("> [!NOTE]\n> First\n> ---", true),
        ("> > Text\n> >\n> > ---", true),
        ("> > ---\n> >\n> > Text", false),
        ("> > ---\n> >", false),
        ("[^a]: ---", true),
        ("[^a]: Text\n\n    > ---", true),
        ("[^a]: ---\n\n        ---", false),
        ("- Text\n  -\t***", true),
        ("- ---\n\n      ---", false),
        ("> > ---\n> >\n> > ```\n> > ---", false),
        ("- ---\n  - [x] ---", false),
        ("> > ---\n> >\n> > - [ ] ***", false),
    ] {
        let dir = TempDir::new("live-row-rule");
        let path = dir.join("rule.md");
        std::fs::write(&path, src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        v.update(cx, |v, cx| {
            let tab = v.tabs.active_mut().unwrap();
            assert!(tab.ensure_editor());
            tab.activate(src.len(), false);
            cx.notify();
        });
        assert_eq!(
            with_tab(&v, cx, |t| t.live_row().unwrap().rule),
            expected,
            "unexpected rule overlay flag for {src:?}"
        );
    }
}

#[test]
fn preview_quoted_dash_rule_and_inline_math_live_editing() {
    // #110: Typing `---` directly below prose inside a blockquote splits into a Rule.
    let dir = TempDir::new("quote-rule-live");
    let path = dir.join("q.md");
    std::fs::write(&path, "> First line").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("end enter");
    cx.simulate_input("---");
    assert_eq!(buffer_text(&v, cx), "> First line\n> ---");
    assert!(
        with_tab(&v, cx, |t| matches!(
            t.doc.blocks.as_slice(),
            [markdown::Block::Quote { blocks, .. }]
                if matches!(blocks.as_slice(), [markdown::Block::Paragraph(_), markdown::Block::Rule])
        )),
        "live-typed `> ---` must split into Paragraph + Rule inside blockquote"
    );

    cx.simulate_keystrokes("backspace");
    assert_eq!(buffer_text(&v, cx), "> First line\n> --");
    assert!(
        with_tab(&v, cx, |t| matches!(
            t.doc.blocks.as_slice(),
            [markdown::Block::Quote { blocks, .. }] if !blocks.iter().any(|b| matches!(b, markdown::Block::Rule))
        )),
        "editing the divider must reparse the quote immediately"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(buffer_text(&v, cx), "> First line\n> ---");
    cx.simulate_keystrokes("ctrl-z");
    // simulate_input sends one keystroke per dash, so undo removes the last one.
    let undone = "> First line\n> --";
    assert_eq!(buffer_text(&v, cx), undone);
    assert_eq!(
        with_tab(&v, cx, |t| t.doc.blocks.clone()),
        markdown::parse_editor(undone).blocks,
        "undo must reparse the quote immediately"
    );

    // #111: Live-editing a paragraph with inline math keeps `*` and `~` visible.
    let dir = TempDir::new("inline-math-live");
    let path = dir.join("m.md");
    let src = r"Compute $2*x + 3*y$ and $\text{Fig.}~1~$ here.";
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    assert_eq!(
        with_tab(&v, cx, |t| {
            t.live()
                .unwrap()
                .word_display(&t.editor.as_ref().unwrap().buffer)
                .text
        }),
        src,
        "inline math must keep `*` and `~` visible in live edit"
    );
    assert!(
        with_tab(&v, cx, |t| t
            .live_row()
            .unwrap()
            .highlights(Theme::dark())
            .is_empty()),
        "inline math must not emit emphasis/strikethrough highlights in live edit"
    );
}

#[test]
fn pdf_success_only_clears_an_export_error() {
    let (v, cx) = open_docs(&["one", "two"]);
    v.update(cx, |v, cx| {
        let id = v.tabs.active().unwrap().id;
        v.finish_pdf_export(id, Err(std::io::Error::other("failed")), cx);
        assert!(v.pdf_toast.is_none());
        assert_eq!(
            v.tabs
                .active()
                .unwrap()
                .warning
                .as_ref()
                .map(|s| s.as_ref()),
            Some("PDF export failed: failed")
        );
        v.finish_pdf_export(id, Ok(()), cx);
        assert!(v.tabs.active().unwrap().warning.is_none());
        v.tabs.active_mut().unwrap().warning = Some("Save failed".into());
        v.finish_pdf_export(id, Ok(()), cx);
        assert_eq!(
            v.tabs
                .active()
                .unwrap()
                .warning
                .as_ref()
                .map(|s| s.as_ref()),
            Some("Save failed")
        );
    });
}

#[test]
fn virtual_eof_only_up_after_tables_uses_the_previous_character() {
    for (src, keys, table) in [
        ("```\nlong code line\n```", "i down", false),
        ("| A | B |\n| - | - |\n| 1 | 2 |", "i down down", true),
    ] {
        let (v, cx, _dir) = vim_preview_doc(src);
        cx.simulate_keystrokes(keys);
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            let live = t.live().unwrap();
            assert!(live.trailing);
            assert_ne!(live.vertical(b, 0), Some(b.previous()));
            assert_eq!(live.vertical(b, -1), table.then(|| b.previous()));
        });
        cx.simulate_keystrokes("ctrl-b");
        cx.simulate_input("x");
        assert_eq!(buffer_text(&v, cx), format!("{src}\n**x**"));
    }
}

#[test]
fn virtual_eof_vim_navigation() {
    for (src, keys) in [
        ("```\ncode\n```", "j"),
        ("| A | B |\n| - | - |\n| 1 | 2 |", "j j"),
    ] {
        let (v, cx, _dir) = vim_preview_doc(src);
        cx.simulate_keystrokes(keys);
        cx.simulate_keystrokes("w i");
        cx.simulate_input("x");
        assert_eq!(buffer_text(&v, cx), format!("{src}\nx"));
    }
}

#[test]
fn virtual_eof_up_returns_to_final_table_row() {
    let src = "| A | B |\n| - | - |\n| 1 | 2 |";
    let (v, cx, _dir) = vim_preview_doc(src);
    cx.simulate_keystrokes("i down down up");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().row), 1);
    assert_eq!(buffer_text(&v, cx), src);
}

#[test]
fn virtual_eof_formatting() {
    for nl in ["\n", "\r\n"] {
        for (key, expected) in [("ctrl-b", "**x**"), ("ctrl-i", "*x*"), ("ctrl-k", "[x]()")] {
            let src = format!("```{nl}code{nl}```");
            let dir = TempDir::new("virtual-format");
            let path = dir.join("note.md");
            std::fs::write(&path, &src).unwrap();
            let (v, cx) = open(vec![load(path)]);
            let row = with_tab(&v, cx, |t| t.list.bounds_for_item(0).unwrap());
            cx.simulate_click(
                point(row.center().x, row.bottom() + px(40.)),
                Default::default(),
            );
            cx.simulate_keystrokes(key);
            cx.simulate_input("x");
            assert_eq!(buffer_text(&v, cx), format!("{src}{nl}{expected}"));
        }
    }
}

#[test]
fn table_cell_escaped_pipe_never_splits_escape() {
    let src = "| A | B |\n| --- | --- |\n| a\\|b | c |";

    // Home + Ctrl+Delete deletes only `a`, keeping `\|b` intact.
    let dir = TempDir::new("cell-pipe-del");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("home ctrl-delete");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| \\|b | c |"
    );

    // Home + Ctrl+Right lands before `\|`, so typing `x` produces `ax\|b`.
    let dir = TempDir::new("cell-pipe-right");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("home ctrl-right");
    cx.simulate_input("x");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| ax\\|b | c |"
    );

    // Clicking between `a` and `|` keeps the caret before `\|`.
    let dir = TempDir::new("cell-pipe-click");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let between = text_point(&v, cx, &[0, 1, 0], 1);
    cx.simulate_click(between, Default::default());
    cx.simulate_input("x");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| ax\\|b | c |"
    );

    // Double-clicking `a` selects only `a` (not `a\`).
    let dir = TempDir::new("cell-pipe-dbl");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    let live_a = with_tab(&v, cx, |t| {
        t.live()
            .unwrap()
            .caret_bounds(t.editor.as_ref().unwrap().buffer.head)
            .unwrap()
            .center()
    });
    cx.simulate_event(MouseDownEvent {
        position: live_a,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: live_a,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.simulate_input("x");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| x\\|b | c |"
    );

    // Vim `w` from `a` lands before `\|`.
    let (v, cx, _dir) = vim_preview_doc(src);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("w i");
    cx.simulate_input("x");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| ax\\|b | c |"
    );
}

#[test]
fn table_cell_formatted_word_selection_and_deletion_keep_delimiters() {
    let src = "| A | B |\n| --- | --- |\n| **bold** next | [example](https://example.com) ok |";

    // Double-click `bold` -> selects only `bold`.
    let dir = TempDir::new("cell-fmt-bold-dbl");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 1, 0], 2);
    cx.simulate_click(p, Default::default());
    let caret = with_tab(&v, cx, |t| {
        t.live()
            .unwrap()
            .caret_bounds(t.editor.as_ref().unwrap().buffer.head)
            .unwrap()
            .center()
    });
    cx.simulate_event(MouseDownEvent {
        position: caret,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: caret,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.simulate_input("new");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| **new** next | [example](https://example.com) ok |"
    );

    // Double-click `example` -> selects only `example`, preserving link URL.
    let dir = TempDir::new("cell-fmt-link-dbl");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_b = text_point(&v, cx, &[0, 1, 1], 8);
    cx.simulate_click(cell_b, Default::default());
    let pos = with_tab(&v, cx, |t| {
        let ed = t.editor.as_ref().unwrap();
        let idx = ed.buffer.text.find("example").unwrap() + 2;
        t.live().unwrap().caret_bounds(idx).unwrap().center()
    });
    cx.simulate_event(MouseDownEvent {
        position: pos,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: pos,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.simulate_input("new");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| **bold** next | [new](https://example.com) ok |"
    );

    // Ctrl+Shift+Right from start of `bold` selects only `bold`.
    let dir = TempDir::new("cell-fmt-shift-right");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("ctrl-shift-right");
    cx.simulate_input("new");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| **new** next | [example](https://example.com) ok |"
    );

    // Ctrl+Delete from start of `bold` does not eat closing `**`.
    let dir = TempDir::new("cell-fmt-ctrl-del");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("ctrl-delete");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| **** next | [example](https://example.com) ok |"
    );

    // Ctrl+Backspace from end of formatted cells deletes cleanly without orphaned markers.
    for (cell_src, expected) in [
        (
            "| A |\n| --- |\n| foo **bar** |",
            "| A |\n| --- |\n| foo  |",
        ),
        (
            "| A |\n| --- |\n| foo [link](https://example.com) |",
            "| A |\n| --- |\n| foo  |",
        ),
        (
            "| A |\n| --- |\n| foo [link text](https://example.com) |",
            "| A |\n| --- |\n| foo [link ](https://example.com) |",
        ),
    ] {
        let dir = TempDir::new("cell-fmt-ctrl-bs");
        let path = dir.join("t.md");
        std::fs::write(&path, cell_src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
        cx.simulate_click(cell_a, Default::default());
        cx.simulate_keystrokes("end ctrl-backspace");
        assert_eq!(buffer_text(&v, cx), expected, "{cell_src}");
    }

    // Boundary Ctrl+Right/Ctrl+Left and Ctrl+Shift+Right/Left must never move backwards
    // or select markers at formatted cell edges.
    let dir = TempDir::new("cell-fmt-edges");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| **bold** |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("end");
    let end_head = with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    cx.simulate_keystrokes("ctrl-right ctrl-shift-right");
    assert_eq!(
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            (b.anchor, b.head)
        }),
        (end_head, end_head)
    );
    cx.simulate_keystrokes("home");
    let home_head = with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head);
    cx.simulate_keystrokes("ctrl-left ctrl-shift-left");
    assert_eq!(
        with_tab(&v, cx, |t| {
            let b = &t.editor.as_ref().unwrap().buffer;
            (b.anchor, b.head)
        }),
        (home_head, home_head)
    );

    // Extending and shrinking Ctrl+Shift+Right/Left keeps selections balanced.
    let dir = TempDir::new("cell-fmt-extend");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| **bold** next |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("ctrl-shift-right ctrl-shift-right");
    cx.simulate_input("replaced");
    assert_eq!(buffer_text(&v, cx), "| A |\n| --- |\n| replaced |");

    // Extending into a multi-word formatted span preserves anchor and balances delimiters,
    // and shrinking back with Ctrl+Shift+Left/Right must not get trapped.
    let dir = TempDir::new("cell-fmt-extend-multi");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| foo **bar baz** |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("home ctrl-shift-right ctrl-shift-right ctrl-shift-left");
    cx.simulate_input("done ");
    assert_eq!(buffer_text(&v, cx), "| A |\n| --- |\n| done **bar baz** |");

    let dir = TempDir::new("cell-fmt-shrink-right");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| **bar baz** qux |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("end ctrl-shift-left ctrl-shift-left ctrl-shift-right");
    cx.simulate_input(" end");
    assert_eq!(buffer_text(&v, cx), "| A |\n| --- |\n| **bar baz** end |");

    // Double-clicking plain text adjacent to bold/link selects balanced Markdown.
    for (cell_src, expected) in [
        ("| A |\n| --- |\n| foo**bar** |", "| A |\n| --- |\n| X |"),
        ("| A |\n| --- |\n| **foo**bar |", "| A |\n| --- |\n| X |"),
        (
            "| A |\n| --- |\n| foo[bar](https://example.com) |",
            "| A |\n| --- |\n| X |",
        ),
    ] {
        let dir = TempDir::new("cell-fmt-adj-dbl");
        let path = dir.join("t.md");
        std::fs::write(&path, cell_src).unwrap();
        let (v, cx) = open(vec![load(path)]);
        let p = text_point(&v, cx, &[0, 1, 0], 1);
        cx.simulate_click(p, Default::default());
        let caret = with_tab(&v, cx, |t| {
            t.live()
                .unwrap()
                .caret_bounds(t.editor.as_ref().unwrap().buffer.head)
                .unwrap()
                .center()
        });
        cx.simulate_event(MouseDownEvent {
            position: caret,
            modifiers: Default::default(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: caret,
            modifiers: Default::default(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.simulate_input("X");
        assert_eq!(buffer_text(&v, cx), expected, "{cell_src}");
    }

    // Caret strictly inside revealed `**` marker + Ctrl+Backspace deletes cleanly.
    let dir = TempDir::new("cell-fmt-mid-marker");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| **bold** |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let cell_a = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_a, Default::default());
    cx.simulate_keystrokes("end left ctrl-backspace");
    assert_eq!(buffer_text(&v, cx), "| A |\n| --- |\n|  |");
}

#[test]
fn table_cell_shift_click_and_boundary_shift_arrows_stay_in_cell() {
    let src = "| A | B |\n| --- | --- |\n| Hello world | 2 |";
    let dir = TempDir::new("cell-grid-bounds");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);

    // Case A: Shift+Click inside the already-active cell extends text selection.
    let start = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(start, Default::default());
    let after_hello = with_tab(&v, cx, |t| {
        let start = t.live().unwrap().range.start;
        t.live().unwrap().caret_bounds(start + 5).unwrap().center()
    });
    cx.simulate_click(after_hello, gpui::Modifiers::shift());
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_none()));
    cx.simulate_input("Hi");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| Hi world | 2 |"
    );

    // Case B: Shift+Left at col 0 start and Shift+Down at last row stay out of grid mode.
    cx.simulate_keystrokes("home shift-left");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_none()));
    cx.simulate_keystrokes("shift-down");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_none()));
    cx.simulate_input("X");
    assert_eq!(
        buffer_text(&v, cx),
        "| A | B |\n| --- | --- |\n| XHi world | 2 |"
    );

    // Shift+Up at header row 0 stays out of grid mode.
    let header_a = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(header_a, Default::default());
    cx.simulate_keystrokes("shift-up");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_none()));
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).starts_with("| !A | B |"));

    // Shift+Right at end of col 0 still enters multi-cell grid selection (cols 0..=1).
    cx.simulate_keystrokes("end shift-right");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_some()));
}

#[test]
fn table_cell_up_down_navigate_multiline_cell_lines_before_rows() {
    let src = "| A | B |\n| --- | --- |\n| Line 1<br>Line 2 | 2 |\n| 3 | 4 |";
    let dir = TempDir::new("cell-multiline-arrows");
    let path = dir.join("t.md");
    std::fs::write(&path, src).unwrap();
    let (v, cx) = open(vec![load(path)]);

    let cell = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell, Default::default());
    cx.simulate_keystrokes("end");
    // Caret is at end of Line 2; Up moves to Line 1 inside the same cell.
    cx.simulate_keystrokes("up");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().row), 1);
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).contains("| Line 1!<br>Line 2 |"));

    // Down moves back to Line 2 inside the same cell.
    cx.simulate_keystrokes("down");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().row), 1);
    cx.simulate_input("?");
    assert!(buffer_text(&v, cx).contains("| Line 1!<br>Line 2? |"));

    // Shift+Up from Line 2 selects upward inside the cell rather than entering grid mode.
    cx.simulate_keystrokes("shift-up");
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_none()));
    assert!(with_tab(&v, cx, |t| !t
        .editor
        .as_ref()
        .unwrap()
        .buffer
        .selection()
        .is_empty()));

    // Up from Line 1 moves to header row 0; Down from Line 2 moves to row 2.
    cx.simulate_keystrokes("home up");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().row), 0);
    cx.simulate_keystrokes("down end down");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().row), 2);
}

#[test]
fn vim_preview_table_motions_and_modes_stay_within_cell_bounds() {
    // 1. Vertical `j` into a shorter cell in a compact table clamps to cell_last (not `|`).
    let (v, cx, _dir) = vim_preview_doc("|Header|B|\n|---|---|\n|1|2|");
    cx.simulate_keystrokes("l l l l l j x");
    assert_eq!(buffer_text(&v, cx), "|Header|B|\n|---|---|\n||2|");

    let (v, cx, _dir) = vim_preview_doc("|Header|B|\n|---|---|\n|1|2|");
    cx.simulate_keystrokes("l l l l l j a");
    cx.simulate_input("Z");
    assert_eq!(buffer_text(&v, cx), "|Header|B|\n|---|---|\n|1Z|2|");

    // 2. Escape from Insert at the start of a later cell stays in that cell.
    let (v, cx, _dir) = vim_preview_doc("| Alpha | Beta |\n| --- | --- |\n| 1 | 2 |");
    let beta = text_point(&v, cx, &[0, 0, 1], 0);
    cx.simulate_click(beta, Default::default());
    cx.simulate_keystrokes("i escape");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().cell.unwrap().col), 1);

    // 3. Counted `1j`, `2j`, `1k` skip the hidden separator line `| --- | --- |`.
    let (v, cx, _dir) = vim_preview_doc("| A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |");
    cx.simulate_keystrokes("1 j");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (1, 0)
    );
    cx.simulate_keystrokes("1 k");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (0, 0)
    );
    cx.simulate_keystrokes("2 j");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (2, 0)
    );

    // 4. `a` at the end of a compact cell and in an empty spaced cell stays inside the cell.
    let (v, cx, _dir) = vim_preview_doc("|Alpha|Beta|\n|---|---|\n|1|2|");
    let end_alpha = text_point(&v, cx, &[0, 0, 0], 5);
    cx.simulate_click(end_alpha, Default::default());
    cx.simulate_keystrokes("a");
    cx.simulate_input("!");
    assert_eq!(buffer_text(&v, cx), "|Alpha!|Beta|\n|---|---|\n|1|2|");

    let (v, cx, _dir) = vim_preview_doc("|  | Beta |\n| --- | --- |\n| 1 | 2 |");
    cx.simulate_keystrokes("a");
    cx.simulate_input("hi");
    cx.simulate_keystrokes("escape");
    let cell_1 = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell_1, Default::default());
    cx.simulate_keystrokes(".");
    assert_eq!(
        buffer_text(&v, cx),
        "| hi | Beta |\n| --- | --- |\n| 1hi | 2 |"
    );

    // 5. `w`/`W` on a header-only table skips `| --- | --- |` and reaches following text.
    for key in ["w", "W"] {
        let (v, cx, _dir) = vim_preview_doc("| A | B |\n| --- | --- |\n\nAfter");
        let b_cell = text_point(&v, cx, &[0, 0, 1], 0);
        cx.simulate_click(b_cell, Default::default());
        cx.simulate_keystrokes(key);
        cx.simulate_keystrokes("i");
        cx.simulate_input("!");
        assert_eq!(
            buffer_text(&v, cx),
            "| A | B |\n| --- | --- |\n\n!After",
            "{key}"
        );
    }

    // Header-only table at EOF must not land on the separator line.
    let (v, cx, _dir) = vim_preview_doc("| A | B |\n| --- | --- |");
    let b_cell = text_point(&v, cx, &[0, 0, 1], 0);
    cx.simulate_click(b_cell, Default::default());
    cx.simulate_keystrokes("w");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (0, 1)
    );

    // 6. `I` and `A` stay in Preview and clamp to the active cell bounds.
    let (v, cx, _dir) = vim_preview_doc("| Alpha | Beta |\n| --- | --- |\n| 1 | 2 |");
    let beta = text_point(&v, cx, &[0, 0, 1], 2);
    cx.simulate_click(beta, Default::default());
    cx.simulate_keystrokes("shift-i");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_input("[");
    cx.simulate_keystrokes("escape shift-a");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    cx.simulate_input("]");
    assert_eq!(
        buffer_text(&v, cx),
        "| Alpha | [Beta] |\n| --- | --- |\n| 1 | 2 |"
    );

    // 7. `.` repeat stays in Preview and clamps in empty spaced and compact cells.
    let (v, cx, _dir) = vim_preview_doc("|  | Beta |\n| --- | --- |\n|  | 2 |");
    cx.simulate_keystrokes("a");
    cx.simulate_input("hi");
    cx.simulate_keystrokes("escape j .");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    assert_eq!(
        buffer_text(&v, cx),
        "| hi | Beta |\n| --- | --- |\n| hi | 2 |"
    );
    let (v, cx, _dir) = vim_preview_doc("|Alpha|Beta|\n|---|---|\n||2|");
    cx.simulate_keystrokes("a");
    cx.simulate_input("hi");
    cx.simulate_keystrokes("escape j .");
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    assert_eq!(buffer_text(&v, cx), "|Ahilpha|Beta|\n|---|---|\n|hi|2|");

    // 8. Counted `1j`/`2j`/`1k` in Visual mode skip `| --- | --- |`.
    let (v, cx, _dir) = vim_preview_doc("| A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |");
    cx.simulate_keystrokes("v 1 j");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (1, 0)
    );
    cx.simulate_keystrokes("1 k");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (0, 0)
    );
    cx.simulate_keystrokes("2 j");
    assert_eq!(
        with_tab(&v, cx, |t| (
            t.live().unwrap().cell.unwrap().row,
            t.live().unwrap().cell.unwrap().col
        )),
        (2, 0)
    );

    // 9. `cell_last` keeps multi-codepoint grapheme clusters intact when clamping.
    let (v, cx, _dir) = vim_preview_doc("|Header|B|\n|---|---|\n|e\u{0301}|2|");
    cx.simulate_keystrokes("l l l l l j");
    assert!(
        with_tab(&v, cx, |t| {
            let live = t.live().unwrap();
            t.editor.as_ref().unwrap().buffer.head == live.range.start
        }),
        "clamping onto combining grapheme cluster must land on its start"
    );

    // 10. `e`/`E`/`b`/`B` exit tables cleanly including CRLF and empty header rows.
    let (v, cx, _dir) = vim_preview_doc("Before\r\n\r\n| A | B |\r\n| --- | --- |\r\n\r\nAfter");
    let a_cell = text_point(&v, cx, &[1, 0, 0], 0);
    cx.simulate_click(a_cell, Default::default());
    cx.simulate_keystrokes("b");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().ix), 0);
    let b_cell = text_point(&v, cx, &[1, 0, 1], 0);
    cx.simulate_click(b_cell, Default::default());
    cx.simulate_keystrokes("e");
    assert_eq!(with_tab(&v, cx, |t| t.live().unwrap().ix), 2);
}

#[test]
fn vim_counted_table_motion_enters_multiline_cell() {
    let (v, cx, _dir) =
        vim_preview_doc("| A | B |\n| --- | --- |\n| Line 1<br>Line 2 | x |\n| Next | y |");
    cx.simulate_keystrokes("2 j i");
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).contains("Line 1<br>!Line 2"));
}

#[test]
fn vim_count_can_exceed_markdown_line_count() {
    let (v, cx, _dir) =
        vim_preview_doc("| A | B |\n| --- | --- |\n| Uno<br>Dos<br>Tres<br>Cuatro | x |");
    cx.simulate_keystrokes("4 j i");
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).contains("Tres<br>!Cuatro"));
}

#[test]
fn vim_counted_cell_breaks_keep_unicode_columns_in_both_directions() {
    let doc = "| ABC | B |\n| --- | --- |\n| Uno<br>猫犬<br>Tres | x |\n| 0123456789012345 | y |";
    let (v, cx, _dir) = vim_preview_doc(doc);
    cx.simulate_keystrokes("l 3 j i");
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).contains("猫犬<br>T!res"));
    let (v, cx, _dir) = vim_preview_doc(doc);
    let bottom = text_point(&v, cx, &[0, 2, 0], 14);
    cx.simulate_click(bottom, Default::default());
    cx.simulate_keystrokes("3 k i");
    cx.simulate_input("!");
    assert!(buffer_text(&v, cx).contains("U!no<br>猫犬"));
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[test]
fn preview_drag_release_on_toolbar_updates_primary() {
    let dir = TempDir::new("primary-release");
    let path = dir.join("file.md");
    std::fs::write(&path, "Hello world here").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let start = text_point(&v, cx, &[0], 6);
    let end = text_point(&v, cx, &[0], 11);
    cx.simulate_click(start, Default::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Default::default());
    assert!(with_tab(&v, cx, |t| t.live().is_some()));
    let above = with_tab(&v, cx, |t| t.list.viewport_bounds().top() - px(4.));
    cx.simulate_mouse_up(point(start.x, above), MouseButton::Left, Default::default());
    assert_eq!(selected(&v, cx).as_deref(), Some("world"));
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some("world")
    );
    // An unrelated release outside the document must leave PRIMARY alone.
    cx.update(|_, cx| cx.write_to_primary(ClipboardItem::new_string("other".into())));
    cx.simulate_mouse_up(point(start.x, above), MouseButton::Left, Default::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
            .as_deref(),
        Some("other")
    );
}

#[test]
fn preview_drag_pending_block_split_keeps_link_target() {
    for separator in ["- Second\n\n", "- "] {
        let dir = TempDir::new("link-split");
        let path = dir.join("file.md");
        std::fs::write(
            &path,
            format!("- First\n{separator}See [Example](https://example.com) for more details."),
        )
        .unwrap();
        let (v, cx) = open(vec![load(path)]);
        let p = text_point(&v, cx, &[0, 0, 0], 0);
        cx.simulate_click(p, Default::default());
        cx.simulate_keystrokes("home");
        cx.simulate_input("X");
        assert!(with_tab(&v, cx, |t| t
            .editor
            .as_ref()
            .unwrap()
            .buffer
            .stale));
        let key = with_tab(&v, cx, |t| {
            t.hits
                .borrow()
                .iter()
                .find(|h| !h.links.is_empty())
                .unwrap()
                .key
                .clone()
        });
        let start = text_point(&v, cx, &key.0, 4);
        let end = text_point(&v, cx, &key.0, 20);
        drag(cx, start, end);
        assert_eq!(selected(&v, cx).as_deref(), Some("Example for more"));
        assert!(buffer_text(&v, cx).starts_with("X- First"));
    }
}

#[test]
fn preview_drag_link_in_list_merged_into_paragraph() {
    let dir = TempDir::new("link-merge");
    let path = dir.join("file.md");
    std::fs::write(
        &path,
        "# First\n2. See [Example](https://example.com) for more details.",
    )
    .unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0], 0);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("home");
    cx.simulate_input("X");
    assert!(buffer_text(&v, cx).starts_with("X# First"));
    let start = text_point(&v, cx, &[1, 0, 0], 4);
    let end = text_point(&v, cx, &[1, 0, 0], 20);
    drag(cx, start, end);
    assert_eq!(selected(&v, cx).as_deref(), Some("Example for more"));
}

#[test]
fn reload_clears_missing_notice_when_file_restored_unchanged() {
    let dir = TempDir::new("reload-restored-same");
    let path = dir.join("note.md");
    std::fs::write(&path, "hello").unwrap();
    let (v, cx) = open(vec![load(path.clone())]);
    cx.dispatch_action(ToggleEdit);
    cx.dispatch_action(ToggleEdit);
    assert!(with_tab(&v, cx, |t| t.editor.is_some() && !t.dirty()));
    std::fs::remove_file(&path).unwrap();
    v.update(cx, |v, cx| v.poll_changes(cx));
    assert!(with_tab(&v, cx, |t| t.missing_notice));
    std::fs::write(&path, "hello").unwrap();
    cx.dispatch_action(Reload);
    assert!(with_tab(&v, cx, |t| !t.missing_notice && t.mtime.is_some()));
}

#[test]
fn preview_in_row_edit_before_paint_does_not_use_stale_layout() {
    let dir = TempDir::new("stale-layout-cell");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A |\n| --- |\n| aaaa<br>éééé |\n\nこんにちは").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let p = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(p, Default::default());
    assert!(with_tab(&v, cx, |t| {
        let live = t.live().unwrap();
        live.caret_bounds(live.range.start).is_some()
    }));
    // Edit and move Down in the same update before GPUI repaints the cell.
    cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            let tab = v.tabs.active_mut().unwrap();
            let live = tab.live().unwrap();
            let start = live.range.start + 2;
            let end = live.range.end;
            let b = &mut tab.editor.as_mut().unwrap().buffer;
            b.goto(start, false);
            b.goto(end, true);
            v.editor_key("backspace", Default::default(), window, cx);
            let live = v.tabs.active().unwrap().live().unwrap();
            assert!(live.caret_bounds(live.range.start).is_none());
            v.editor_key("down", Default::default(), window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(buffer_text(&v, cx), "| A |\n| --- |\n| aa |\n\nこんにちは");
}

#[test]
fn vim_code_block_word_motions_do_not_wrap_or_hit_hidden_fences() {
    // Leading blank line before a code block must not wrap `b` forward to `beta`.
    let (v, cx, _dir) = vim_preview_doc("\n```\nalpha beta\n```");
    let start = "\n```\n".len();
    v.update(cx, |v, cx| {
        let tab = v.tabs.active_mut().unwrap();
        assert!(tab.ensure_editor());
        tab.activate(start, false);
        cx.notify();
    });
    cx.simulate_keystrokes("b");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        start
    );

    // Entering a fenced code block from prose with `e` / `b` skips hidden fences.
    let src = "above\n\n```rust\nlet alpha = 1;\n```\n\nbelow";
    let (v, cx, _dir) = vim_preview_doc(src);
    v.update(cx, |v, cx| {
        let tab = v.tabs.active_mut().unwrap();
        assert!(tab.ensure_editor());
        tab.activate(4, false); // 'e' of "above"
        cx.notify();
    });
    cx.simulate_keystrokes("e");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        src.find("let").unwrap() + 2 // 't' of "let"
    );

    v.update(cx, |v, cx| {
        let tab = v.tabs.active_mut().unwrap();
        tab.activate(src.find("below").unwrap(), false);
        cx.notify();
    });
    cx.simulate_keystrokes("b");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        src.find(';').unwrap()
    );
}

#[test]
fn vim_table_cell_keeps_atomic_tokens_and_dot_repeat_safe() {
    let src = "| 123456 | B |\n| --- | --- |\n| a\\| | y |";
    let (v, cx, _dir) = vim_preview_doc(src);
    let p = text_point(&v, cx, &[0, 0, 0], 5);
    cx.simulate_click(p, Default::default());
    cx.simulate_keystrokes("j i");
    cx.simulate_input("X");
    assert_eq!(
        buffer_text(&v, cx),
        "| 123456 | B |\n| --- | --- |\n| aX\\| | y |"
    );
    // `Esc` steps back to `X`; `l` moves onto `\|`, and `a` appends after `\|`.
    cx.simulate_keystrokes("escape l a");
    cx.simulate_input("Y");
    assert_eq!(
        buffer_text(&v, cx),
        "| 123456 | B |\n| --- | --- |\n| aX\\|Y | y |"
    );

    // Repeating an insert ending in `\` via `.` in a tight-pipe cell pads the pipe.
    let compact = "| A | B |\n| --- | --- |\n|foo|bar|";
    let (v, cx, _dir) = vim_preview_doc(compact);
    let a = text_point(&v, cx, &[0, 0, 0], 0);
    cx.simulate_click(a, Default::default());
    cx.simulate_keystrokes("shift-a");
    cx.simulate_input("\\");
    cx.simulate_keystrokes("escape j .");
    assert_eq!(
        buffer_text(&v, cx),
        "| A\\ | B |\n| --- | --- |\n|foo\\ |bar|"
    );
}

#[test]
fn vim_visual_exits_on_link_drag_and_outside_table_right_click() {
    let (v, cx, _dir) = vim_preview_doc("| A | B |\n| --- | --- |\n| x | y |\n\nOutside");
    let cell = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell, Default::default());
    cx.simulate_keystrokes("v");
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));
    let outside = text_point(&v, cx, &[1], 1);
    cx.simulate_mouse_down(outside, MouseButton::Right, Default::default());
    assert!(with_tab(&v, cx, |t| !t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));

    let (v, cx, _dir) = vim_preview_doc("First\n\nSee [Example](https://example.com) now.");
    let first = text_point(&v, cx, &[0], 0);
    cx.simulate_click(first, Default::default());
    cx.simulate_keystrokes("v");
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));
    let start = text_point(&v, cx, &[1], 4);
    let end = text_point(&v, cx, &[1], 11);
    drag(cx, start, end);
    assert!(with_tab(&v, cx, |t| !t
        .editor
        .as_ref()
        .unwrap()
        .vim
        .visual()));
}

#[test]
fn right_click_preserves_grid_selection_and_cell_right_edge() {
    let dir = TempDir::new("right-click-grid");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A | B |\n| --- | --- |\n| a | b |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let c0 = text_point(&v, cx, &[0, 0, 0], 0);
    let c1 = text_point(&v, cx, &[0, 1, 1], 0);
    drag(cx, c0, c1);
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_some()));
    cx.simulate_mouse_down(c1, MouseButton::Right, Default::default());
    assert!(with_tab(&v, cx, |t| t.live().unwrap().grid.is_some()));
    assert!(cx.update(|_, cx| v.read(cx).has_selection()));
    assert!(cx.debug_bounds("menu-copy").is_some());

    // Double-click single-char cell and right-click its right half.
    let cell = text_point(&v, cx, &[0, 1, 0], 0);
    cx.simulate_click(cell, Default::default());
    let right_half = with_tab(&v, cx, |t| {
        let live = t.live().unwrap();
        let start = live.caret_bounds(live.range.start).unwrap();
        let end = live.caret_bounds(live.range.end).unwrap();
        point(end.left() - px(0.5), start.center().y)
    });
    cx.simulate_event(MouseDownEvent {
        position: cell,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: cell,
        modifiers: Default::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    assert!(cx.update(|_, cx| v.read(cx).has_selection()));
    cx.simulate_mouse_down(right_half, MouseButton::Right, Default::default());
    assert!(cx.update(|_, cx| v.read(cx).has_selection()));
    assert!(cx.debug_bounds("menu-copy").is_some());
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[test]
fn table_grid_drag_release_outside_viewport_updates_primary() {
    let dir = TempDir::new("grid-primary-out");
    let path = dir.join("t.md");
    std::fs::write(&path, "| A | B |\n| --- | --- |\n| x | y |").unwrap();
    let (v, cx) = open(vec![load(path)]);
    let c0 = text_point(&v, cx, &[0, 0, 0], 0);
    let c1 = text_point(&v, cx, &[0, 1, 1], 0);
    let above = with_tab(&v, cx, |t| t.list.viewport_bounds().top() - px(20.));
    cx.simulate_mouse_down(c0, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(c1, Some(MouseButton::Left), Default::default());
    cx.simulate_mouse_up(point(c1.x, above), MouseButton::Left, Default::default());
    let primary = cx
        .update(|_, cx| cx.read_from_primary().and_then(|c| c.text()))
        .unwrap_or_default();
    assert!(
        primary.contains("| A") && primary.contains("| x"),
        "{primary:?}"
    );
}

#[test]
fn virtual_eof_shift_up_and_vim_commands_protect_preceding_blocks() {
    // Shift+Up from the virtual line below a piped table must not select " |".
    let table = "| A | B |\n| --- | --- |\n| x | y |";
    let (v, cx, _dir) = vim_preview_doc(table);
    cx.simulate_keystrokes("i down down shift-up");
    cx.simulate_input("z");
    assert_eq!(buffer_text(&v, cx), "| A | B |\n| --- | --- |\n| x | yz |");

    // Vim line commands on virtual EOF after a code fence must not alter the fence.
    let fenced = "```\nfoo bar\n```";
    let (v, cx, _dir) = vim_preview_doc(fenced);
    cx.simulate_keystrokes("j d d h 0 x i escape");
    assert_eq!(buffer_text(&v, cx), fenced);
    assert!(with_tab(&v, cx, |t| t
        .editor
        .as_ref()
        .unwrap()
        .buffer
        .virtual_line
        .is_some()));

    // `b` from virtual EOF after a code fence lands on the last word inside the fence.
    cx.simulate_keystrokes("b");
    assert_eq!(
        with_tab(&v, cx, |t| t.editor.as_ref().unwrap().buffer.head),
        fenced.find("bar").unwrap()
    );
}
