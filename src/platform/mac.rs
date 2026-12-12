//! LaunchServices delivers file-open events separately from argv on macOS.
use std::path::PathBuf;

pub fn finder_paths(urls: Vec<String>) -> Vec<PathBuf> {
    urls.into_iter()
        .filter_map(|url| reqwest::Url::parse(&url).ok()?.to_file_path().ok())
        .collect()
}

// Registration hooks keep the OS API calls at the entry point while allowing
// headless tests to exercise these exact delivery closures.
pub fn configure(
    register_urls: impl FnOnce(Box<dyn FnMut(Vec<String>)>),
    register_reopen: impl FnOnce(Box<dyn FnMut()>),
    tx: futures::channel::mpsc::UnboundedSender<Vec<PathBuf>>,
) {
    let reopen = tx.clone();
    register_urls(Box::new(move |urls| {
        let paths = finder_paths(urls);
        if !paths.is_empty() {
            let _ = tx.unbounded_send(paths);
        }
    }));
    register_reopen(Box::new(move || {
        let _ = reopen.unbounded_send(Vec::new());
    }));
}

#[cfg(target_os = "macos")]
pub fn install_menus(cx: &mut gpui::App) {
    use crate::viewer::{CloseTab, CopySelection, NextTab, Open, PrevTab, Quit, Reload, SelectAll};
    use crate::viewer::{NewFile, Save, SaveAs, ToggleEdit, ToggleLive};
    use gpui::{KeyBinding, Menu, MenuItem, OsAction, SystemMenuType};
    cx.bind_keys([
        KeyBinding::new("cmd-n", NewFile, None),
        KeyBinding::new("cmd-e", ToggleEdit, None),
        KeyBinding::new("cmd-shift-e", ToggleLive, None),
        KeyBinding::new("cmd-s", Save, None),
        KeyBinding::new("cmd-shift-s", SaveAs, None),
        KeyBinding::new("cmd-o", Open, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-r", Reload, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-shift-[", PrevTab, None),
        KeyBinding::new("cmd-c", CopySelection, Some("Viewer")),
        KeyBinding::new("cmd-a", SelectAll, Some("Viewer")),
    ]);
    cx.set_menus(vec![
        Menu {
            name: "mdeditor".into(),
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Quit mdeditor", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New", NewFile),
                MenuItem::action("Open…", Open),
                MenuItem::action("Save", Save),
                MenuItem::action("Save As…", SaveAs),
                MenuItem::action("Edit / Preview", ToggleEdit),
                MenuItem::action("Live Preview", ToggleLive),
                MenuItem::action("Close Tab", CloseTab),
            ],
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Copy", CopySelection, OsAction::Copy),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Reload", Reload),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PrevTab),
            ],
        },
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registered_events_deliver_files_and_dock_reopens() {
        let mut urls = None;
        let mut reopen = None;
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        configure(
            |callback| urls = Some(callback),
            |callback| reopen = Some(callback),
            tx,
        );
        let mut urls = urls.expect("Finder handler registered");
        urls(vec!["file:///tmp/a%20b.md".into()]);
        assert_eq!(rx.try_recv().unwrap(), vec![PathBuf::from("/tmp/a b.md")]);
        urls(vec!["https://example.com".into()]);
        assert!(
            rx.try_recv().is_err(),
            "non-file events must not open empty windows"
        );
        reopen.expect("Dock handler registered")();
        assert!(rx.try_recv().unwrap().is_empty());
    }

    #[test]
    fn finder_decodes_files_and_ignores_other_urls() {
        assert_eq!(
            finder_paths(vec![
                "file:///tmp/a%20b%23.md".into(),
                "https://example.com/a.md".into(),
                "not a URL".into(),
                "file:///tmp/%E6%97%A5%E6%9C%AC%E8%AA%9E.md".into(),
            ]),
            vec![
                PathBuf::from("/tmp/a b#.md"),
                PathBuf::from("/tmp/日本語.md")
            ]
        );
        assert!(finder_paths(vec![]).is_empty());
    }
}
