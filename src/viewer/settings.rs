//! Settings are read by the document preload worker and applied before the first frame.
use super::*;
use gpui::{KeyBinding, Keystroke};
use std::{collections::BTreeMap, io};

/// Each alias can be rebound independently. The default stroke identifies it on disk.
/// Viewer-only selection and scrolling stay fixed.
fn bindings() -> Vec<(&'static str, KeyBinding)> {
    vec![
        (
            "Source / Preview",
            KeyBinding::new("ctrl-e", ToggleEdit, Some("!Settings")),
        ),
        ("Save", KeyBinding::new("ctrl-s", Save, Some("!Settings"))),
        (
            "Save as",
            KeyBinding::new("ctrl-shift-s", SaveAs, Some("!Settings")),
        ),
        (
            "New file",
            KeyBinding::new("ctrl-n", NewFile, Some("!Settings")),
        ),
        (
            "Open file",
            KeyBinding::new("ctrl-o", Open, Some("!Settings")),
        ),
        (
            "Close tab",
            KeyBinding::new("ctrl-w", CloseTab, Some("!Settings")),
        ),
        (
            "Next tab",
            KeyBinding::new("ctrl-tab", NextTab, Some("!Settings")),
        ),
        (
            "Next tab",
            KeyBinding::new("ctrl-pagedown", NextTab, Some("!Settings")),
        ),
        (
            "Previous tab",
            KeyBinding::new("ctrl-shift-tab", PrevTab, Some("!Settings")),
        ),
        (
            "Previous tab",
            KeyBinding::new("ctrl-pageup", PrevTab, Some("!Settings")),
        ),
        (
            "Reload",
            KeyBinding::new("ctrl-r", Reload, Some("!Settings")),
        ),
        ("Reload", KeyBinding::new("f5", Reload, Some("!Settings"))),
        ("Quit", KeyBinding::new("ctrl-q", Quit, Some("!Recording"))),
        ("", KeyBinding::new("up", ScrollUp, Some("Viewer"))),
        ("", KeyBinding::new("down", ScrollDown, Some("Viewer"))),
        ("", KeyBinding::new("pageup", PageUp, Some("Viewer"))),
        ("", KeyBinding::new("pagedown", PageDown, Some("Viewer"))),
        ("", KeyBinding::new("home", Top, Some("Viewer"))),
        ("", KeyBinding::new("end", Bottom, Some("Viewer"))),
        ("", KeyBinding::new("ctrl-c", CopySelection, Some("Viewer"))),
        ("", KeyBinding::new("ctrl-a", SelectAll, Some("Viewer"))),
        ("", KeyBinding::new("escape", Cancel, Some("Viewer"))),
        #[cfg(target_os = "macos")]
        (
            "New file",
            KeyBinding::new("cmd-n", NewFile, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Source / Preview",
            KeyBinding::new("cmd-e", ToggleEdit, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        ("Save", KeyBinding::new("cmd-s", Save, Some("!Settings"))),
        #[cfg(target_os = "macos")]
        (
            "Save as",
            KeyBinding::new("cmd-shift-s", SaveAs, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Open file",
            KeyBinding::new("cmd-o", Open, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Close tab",
            KeyBinding::new("cmd-w", CloseTab, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Reload",
            KeyBinding::new("cmd-r", Reload, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        ("Quit", KeyBinding::new("cmd-q", Quit, Some("!Recording"))),
        #[cfg(target_os = "macos")]
        (
            "Next tab",
            KeyBinding::new("cmd-shift-]", NextTab, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Previous tab",
            KeyBinding::new("cmd-shift-[", PrevTab, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        ("", KeyBinding::new("cmd-c", CopySelection, Some("Viewer"))),
        #[cfg(target_os = "macos")]
        ("", KeyBinding::new("cmd-a", SelectAll, Some("Viewer"))),
        (
            "Settings",
            KeyBinding::new("ctrl-,", Settings, Some("!Settings")),
        ),
        #[cfg(target_os = "macos")]
        (
            "Settings",
            KeyBinding::new("cmd-,", Settings, Some("!Settings")),
        ),
        (
            "Switch to tab 1",
            KeyBinding::new("ctrl-1", SelectTab(0), Some("!Settings")),
        ),
        (
            "Switch to tab 2",
            KeyBinding::new("ctrl-2", SelectTab(1), Some("!Settings")),
        ),
        (
            "Switch to tab 3",
            KeyBinding::new("ctrl-3", SelectTab(2), Some("!Settings")),
        ),
        (
            "Switch to tab 4",
            KeyBinding::new("ctrl-4", SelectTab(3), Some("!Settings")),
        ),
        (
            "Switch to tab 5",
            KeyBinding::new("ctrl-5", SelectTab(4), Some("!Settings")),
        ),
        (
            "Switch to tab 6",
            KeyBinding::new("ctrl-6", SelectTab(5), Some("!Settings")),
        ),
        (
            "Switch to tab 7",
            KeyBinding::new("ctrl-7", SelectTab(6), Some("!Settings")),
        ),
        (
            "Switch to tab 8",
            KeyBinding::new("ctrl-8", SelectTab(7), Some("!Settings")),
        ),
        (
            "Switch to tab 9",
            KeyBinding::new("ctrl-9", SelectTab(8), Some("!Settings")),
        ),
        (
            "Switch to tab 10",
            KeyBinding::new("ctrl-0", SelectTab(9), Some("!Settings")),
        ),
        (
            "Zoom in",
            KeyBinding::new("ctrl-+", ZoomIn, Some("!Settings")),
        ),
        (
            "Zoom in",
            KeyBinding::new("ctrl-=", ZoomIn, Some("!Settings")),
        ),
        (
            "Zoom out",
            KeyBinding::new("ctrl--", ZoomOut, Some("!Settings")),
        ),
    ]
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Zoom(i16);

impl Default for Zoom {
    fn default() -> Self {
        Self(100)
    }
}

impl Zoom {
    fn step(self, delta: i16) -> Self {
        Self((self.0 + delta).clamp(50, 200))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct TabLimit(u8);

impl Default for TabLimit {
    fn default() -> Self {
        Self(30)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum ToastPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

const CORNERS: [(&str, &str, ToastPosition); 4] = [
    ("top-left", "Top left", ToastPosition::TopLeft),
    ("top-right", "Top right", ToastPosition::TopRight),
    ("bottom-left", "Bottom left", ToastPosition::BottomLeft),
    ("bottom-right", "Bottom right", ToastPosition::BottomRight),
];

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Preferences {
    path: Option<PathBuf>,
    pub(crate) ui_font: Option<String>,
    pub(crate) mono_font: Option<String>,
    theme: Option<bool>, // None follows the system, true is dark.
    pub(super) toast_position: ToastPosition,
    vim: bool,
    zoom: Zoom,
    tab_limit: TabLimit,
    keys: BTreeMap<String, String>,
}

impl gpui::Global for Preferences {}

fn config_path() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(target_os = "macos")]
    let base = var("HOME")?.join("Library/Application Support");
    #[cfg(windows)]
    let base = var("APPDATA")?;
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|p| p.join(".config")))?;
    Some(base.join("mdeditor/settings.json"))
}

const VIM_PAGES: [(&str, &str); 2] = [("Vim page down", "ctrl-j"), ("Vim page up", "ctrl-k")];

fn allowed_for(id: &str, key: &str) -> bool {
    if VIM_PAGES.iter().any(|&(_, default)| default == id) {
        return key == "ctrl-k"
            || (allowed(key)
                && !matches!(key, "ctrl-r" | "ctrl-d" | "ctrl-u" | "ctrl-f" | "ctrl-["));
    }
    allowed(key)
}

fn allowed(key: &str) -> bool {
    let Ok(k) = Keystroke::parse(key) else {
        return false;
    };
    let m = k.modifiers;
    let function = k
        .key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    !key.contains(char::is_whitespace)
        && k.unparse() == key
        && !k.key.is_empty()
        && (m.control || m.platform || m.alt || function)
        && !matches!(
            k.key.as_str(),
            "escape" | "control" | "alt" | "shift" | "platform" | "function"
        )
        && !((m.control || m.platform)
            && !m.alt
            && matches!(
                k.key.as_str(),
                "c" | "v"
                    | "x"
                    | "b"
                    | "i"
                    | "k"
                    | "a"
                    | "z"
                    | "y"
                    | "left"
                    | "right"
                    | "home"
                    | "end"
                    | "backspace"
                    | "delete"
            ))
}

impl Preferences {
    pub(super) fn tab_label(&self, title: &SharedString) -> SharedString {
        use unicode_segmentation::UnicodeSegmentation;
        let limit = usize::from(self.tab_limit.0);
        if title.len() <= limit {
            return title.clone();
        }
        // Reserve three characters for the suffix only when the name overflows.
        let mut chars = title.grapheme_indices(true);
        if let Some((end, _)) = chars.nth(limit - 3)
            && chars.nth(2).is_some()
        {
            return format!("{}...", &title[..end]).into();
        }
        title.clone()
    }

    pub fn load() -> Self {
        Self::read(config_path())
    }

    pub(super) fn read(path: Option<PathBuf>) -> Self {
        let mut p = Self {
            path,
            ..Self::default()
        };
        let Some(data) = p
            .path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        else {
            return p;
        };
        p.ui_font = data["ui_font"].as_str().map(str::to_owned);
        p.mono_font = data["mono_font"].as_str().map(str::to_owned);
        if let Some((_, _, position)) = CORNERS
            .iter()
            .find(|(key, _, _)| data["toast_position"] == *key)
        {
            p.toast_position = *position;
        }
        p.theme = match data["theme"].as_str() {
            Some("light") => Some(false),
            Some("dark") => Some(true),
            _ => None,
        };
        if let Some(percent) = data["zoom"]
            .as_u64()
            .filter(|n| (50..=200).contains(n) && n % 10 == 0)
        {
            p.zoom = Zoom(percent as i16);
        }
        if let Some(limit) = data["tab_title_limit"]
            .as_u64()
            .filter(|n| (4..=255).contains(n))
        {
            p.tab_limit = TabLimit(limit as u8);
        }
        p.vim = data["vim"].as_bool().unwrap_or(false);
        if let Some(keys) = data["keybinds"].as_object().filter(|k| !k.is_empty()) {
            let mut seen = std::collections::HashSet::new();
            let mut conflict = false;
            for (label, b) in bindings() {
                if label.is_empty() {
                    continue;
                }
                let id = b.keystrokes()[0].unparse();
                let mut key = keys
                    .get(&id)
                    .and_then(|k| k.as_str())
                    .filter(|k| allowed(k))
                    .unwrap_or(&id);
                // Older settings can already use a new default shortcut.
                // Give the new action the stroke freed by that remapping.
                let action = b.action().as_any();
                if key == id
                    && (action.is::<SelectTab>() || action.is::<ZoomIn>() || action.is::<ZoomOut>())
                {
                    while let Some((original, _)) = p.keys.iter().find(|(_, v)| *v == key) {
                        key = original;
                    }
                }
                if !seen.insert(key.to_owned()) {
                    p.keys.clear();
                    conflict = true;
                    break;
                }
                if key != id {
                    p.keys.insert(id.clone(), key.to_owned());
                }
            }
            if conflict {
                seen.clear();
                for (label, b) in bindings() {
                    if !label.is_empty() {
                        seen.insert(b.keystrokes()[0].unparse());
                    }
                }
            }
            // Vim aliases are local to the modal handler, never global GPUI actions.
            for (_, id) in VIM_PAGES {
                let key = keys
                    .get(id)
                    .and_then(|k| k.as_str())
                    .filter(|k| k.is_empty() || allowed_for(id, k))
                    .unwrap_or(id);
                if seen.insert(key.to_owned()) {
                    if key != id {
                        p.keys.insert(id.into(), key.into());
                    }
                } else {
                    // Preserve older global shortcuts that already use Ctrl+J.
                    p.keys.insert(id.into(), String::new());
                }
            }
        }
        p
    }

    fn save(&self) -> io::Result<()> {
        let dir = self
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .ok_or_else(|| io::Error::other("No configuration directory"))?;
        std::fs::create_dir_all(dir)?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        let theme = match self.theme {
            None => "system",
            Some(true) => "dark",
            Some(false) => "light",
        };
        serde_json::to_writer_pretty(
            &file,
            &serde_json::json!({
                "theme": theme,
                "toast_position": CORNERS.iter().find(|(_, _, pos)| *pos == self.toast_position).unwrap().0,
                "ui_font": self.ui_font,
                "mono_font": self.mono_font,
                "zoom": self.zoom.0,
                "tab_title_limit": self.tab_limit.0,
                "vim": self.vim,
                "keybinds": self.keys,
            }),
        )?;
        file.persist(self.path.as_ref().unwrap())?;
        Ok(())
    }

    pub fn install(self, cx: &mut App) {
        let keys = bindings()
            .into_iter()
            .map(|(_, b)| {
                if !self.keys.is_empty()
                    && let Some(key) = self.keys.get(&b.keystrokes()[0].unparse())
                {
                    return KeyBinding::load(
                        key,
                        b.action().boxed_clone(),
                        b.predicate(),
                        false,
                        None,
                        cx.keyboard_mapper().as_ref(),
                    )
                    .unwrap_or(b);
                }
                b
            })
            .collect::<Vec<_>>();
        cx.clear_key_bindings();
        let mut installed: Vec<KeyBinding> = keys
            .into_iter()
            .filter(|b| !self.vim || b.keystrokes()[0].unparse() != "ctrl-r")
            .collect();
        // On macOS, GPUI normalizes shifted symbols `Cmd+Shift+]` / `[` to
        // `cmd-}` / `cmd-{` (shift = false); register those runtime aliases too.
        let aliases: Vec<KeyBinding> = installed
            .iter()
            .filter_map(|b| {
                let alias = match b.keystrokes()[0].unparse().as_str() {
                    "cmd-shift-]" => "cmd-}",
                    "cmd-shift-[" => "cmd-{",
                    _ => return None,
                };
                KeyBinding::load(
                    alias,
                    b.action().boxed_clone(),
                    b.predicate(),
                    false,
                    None,
                    cx.keyboard_mapper().as_ref(),
                )
                .ok()
            })
            .collect();
        installed.extend(aliases);
        cx.bind_keys(installed);
        cx.set_global(self);
        #[cfg(target_os = "macos")]
        crate::platform::mac::install_menus(cx);
    }

    pub(super) fn stroke<'a>(&'a self, id: &'a str) -> &'a str {
        self.keys.get(id).map_or(id, String::as_str)
    }

    pub(super) fn hint(&self, key: &str) -> String {
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        display_key(self.stroke(&format!("{modifier}-{key}")))
    }
}

fn display_key(key: &str) -> String {
    if key.is_empty() {
        return "Unbound".into();
    }
    let mut result = String::new();
    let mut rest = key;
    while rest != "-"
        && let Some((modifier, end)) = rest.split_once('-')
    {
        result.push_str(&modifier[..1].to_ascii_uppercase());
        result.push_str(&modifier[1..]);
        result.push('+');
        rest = end;
    }
    result
        + &match rest {
            "pagedown" => "PgDn".into(),
            "pageup" => "PgUp".into(),
            "tab" => "Tab".into(),
            _ => rest.to_uppercase(),
        }
}

struct FontPicker {
    mono: bool,
    query: String,
    names: Vec<(String, String)>,
    matches: Vec<usize>,
    scroll: gpui::UniformListScrollHandle,
}

impl FontPicker {
    fn new(mono: bool, names: Vec<String>) -> Self {
        let mut names: Vec<_> = names.into_iter().map(|n| (n.to_lowercase(), n)).collect();
        names.sort_unstable();
        names.dedup();
        Self {
            mono,
            query: String::new(),
            matches: (0..names.len()).collect(),
            names,
            scroll: Default::default(),
        }
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.matches.clear();
        self.matches.extend(
            self.names
                .iter()
                .enumerate()
                .filter_map(|(i, (key, _))| key.contains(&query).then_some(i)),
        );
        self.scroll
            .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
    }
}

pub(super) struct Panel {
    viewport: Option<gpui::Size<gpui::Pixels>>,
    above: bool,
    menu_height: gpui::Pixels,
    pub(super) dropdown: Option<&'static str>,
    picker: Option<FontPicker>,
    draft: Preferences,
    commands: Vec<(&'static str, String)>,
    pub(super) recording: Option<String>,
    pub(super) error: Option<String>,
}

impl Viewer {
    pub(super) fn current_theme(&self, appearance: gpui::WindowAppearance) -> Theme {
        match self.panel.as_ref().map_or(&self.prefs, |p| &p.draft).theme {
            None => Theme::for_appearance(appearance),
            Some(true) => Theme::dark(),
            Some(false) => Theme::light(),
        }
    }

    pub(super) fn zoom_factor(&self) -> f32 {
        f32::from(self.prefs.zoom.0) / 100.
    }

    pub(super) fn zoom_by(&mut self, delta: i16, cx: &mut Context<Self>) {
        let zoom = self.prefs.zoom.step(delta);
        if zoom != self.prefs.zoom {
            self.set_zoom(zoom);
            cx.notify();
        }
    }

    fn set_zoom(&mut self, zoom: Zoom) {
        self.prefs.zoom = zoom;
        for tab in self.tabs.iter_mut() {
            let top = tab.list.logical_scroll_top();
            tab.list.reset(tab.list.item_count());
            tab.list.scroll_to(top);
            tab.code_scroll.borrow_mut().clear();
        }
    }

    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(ed) = self.editor() {
            ed.vim.pending.clear();
        }
        self.panel = Some(Panel {
            viewport: None,
            above: false,
            menu_height: px(260.),
            dropdown: None,
            picker: None,
            draft: self.prefs.clone(),
            commands: VIM_PAGES
                .into_iter()
                .map(|(label, id)| (label, id.to_owned()))
                .chain(
                    bindings()
                        .into_iter()
                        .filter(|(label, _)| !label.is_empty())
                        .map(|(label, b)| (label, b.keystrokes()[0].unparse())),
                )
                .collect(),
            recording: None,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn settings_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        let p = self.panel.as_mut().unwrap();
        p.error = None;
        if k.key == "escape" {
            if p.dropdown.is_some() || p.picker.is_some() {
                self.dismiss_menu(cx);
                return;
            }
            if p.recording.take().is_none() {
                self.panel = None
            }
        } else if let Some(font) = &mut p.picker {
            if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
                cx.stop_propagation();
                return;
            }
            match k.key.as_str() {
                "backspace" => {
                    font.query.pop();
                }
                "space" => font.query.push(' '),
                key if key.chars().count() == 1 => font.query.push_str(key),
                _ => return,
            }
            font.filter();
        } else if let Some(id) = &p.recording {
            let key = k.unparse();
            if !allowed_for(id, &key) {
                p.error =
                    Some("Use a modifier or function key. Editing shortcuts are reserved.".into());
            } else if p.draft.vim && key == "ctrl-r" {
                p.error = Some("Ctrl+R is reserved for Vim redo while Vim mode is enabled.".into());
            } else if let Some((label, _)) = p.commands.iter().find(|(_, other)| {
                other != id
                    && p.draft.stroke(other) == key
                    && (p.draft.vim || !VIM_PAGES.iter().any(|&(_, alias)| alias == other))
            }) {
                p.error = Some(format!("{} is assigned to {label}.", display_key(&key)));
            } else {
                // Match Preferences::read even if Vim is enabled again before Save.
                if !p.draft.vim {
                    for (_, alias) in VIM_PAGES {
                        if p.draft.stroke(alias) == key {
                            p.draft.keys.insert(alias.into(), String::new());
                        }
                    }
                }
                if key == *id {
                    p.draft.keys.remove(id);
                } else {
                    p.draft.keys.insert(id.clone(), key);
                }
                p.recording = None;
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let p = self.panel.as_mut().unwrap();
        if p.draft.vim && p.draft.keys.values().any(|k| k == "ctrl-r") {
            p.error = Some("Ctrl+R is reserved for Vim redo while Vim mode is enabled.".into());
            cx.notify();
            return;
        }
        if let Err(e) = p.draft.save() {
            p.error = Some(format!("Could not save settings. {e}"));
        } else {
            if self.prefs.vim != p.draft.vim {
                for tab in self.tabs.iter_mut() {
                    if let Some(ed) = tab.editor.as_mut() {
                        ed.vim = Default::default();
                    }
                }
            }
            let draft = self.panel.take().unwrap().draft;
            let fonts_changed =
                self.prefs.ui_font != draft.ui_font || self.prefs.mono_font != draft.mono_font;
            if fonts_changed || self.prefs.zoom != draft.zoom {
                self.set_zoom(draft.zoom);
            }
            if self.prefs.tab_limit != draft.tab_limit {
                self.revealed_tab = None;
            }
            self.prefs = draft;
            self.prefs.clone().install(cx);
            if fonts_changed {
                self.fonts = crate::pick_fonts(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn vim_normal(&self) -> bool {
        self.prefs.vim && self.vim_state().is_none_or(vim::State::normal)
    }
    pub(super) fn vim_enabled(&self) -> bool {
        self.prefs.vim
    }
}

const SELECT_WIDTH: f32 = 155.;
const FONT_MENU_WIDTH: f32 = 280.;

fn select_trigger(
    id: &'static str,
    label: SharedString,
    open: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .w(px(SELECT_WIDTH))
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .justify_between()
        .items_center()
        .px_3()
        .h(px(30.))
        .rounded_md()
        .bg(t.code_bg)
        .cursor_pointer()
        .hover(move |s| s.bg(t.hover))
        .gap_2()
        .child(div().min_w_0().truncate().child(label))
        .child(if open { "▴" } else { "▾" })
}

impl Panel {
    pub(super) fn check_menu_bounds(&mut self, size: gpui::Size<gpui::Pixels>) {
        if self.viewport.is_some_and(|old| old != size) {
            self.dropdown = None;
            self.picker = None;
            self.viewport = None;
        }
    }

    fn place_menu(&mut self, event: &gpui::ClickEvent, window: &Window) {
        self.viewport = Some(window.viewport_size());
        let above = event.position().y;
        let below = window.viewport_size().height - above;
        self.above = above > below;
        // The click can land anywhere in the 30px trigger. Reserve its full height.
        self.menu_height = above.max(below) - px(38.);
    }

    fn popup(&self, menu: impl IntoElement, width: f32) -> gpui::Deferred {
        let mut anchor = anchored().snap_to_window_with_margin(px(8.));
        if self.above {
            anchor = anchor.anchor(gpui::Corner::BottomLeft);
        }
        deferred(
            anchor
                .offset(point(
                    px(SELECT_WIDTH - width),
                    if self.above { px(-30.) } else { px(0.) },
                ))
                .child(menu),
        )
    }

    fn select<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        options: &[(&'static str, &'static str, T)],
        current: T,
        field: fn(&mut Preferences) -> &mut T,
        t: Theme,
        cx: &mut Context<Viewer>,
    ) -> gpui::Div {
        let open = self.dropdown == Some(id);
        let label = options.iter().find(|entry| entry.2 == current).unwrap().1;
        let trigger = select_trigger(id, label.into(), open, t).on_click(cx.listener(
            move |this, event, window, cx| {
                cx.stop_propagation();
                let panel = this.panel.as_mut().unwrap();
                panel.place_menu(event, window);
                panel.recording = None;
                panel.picker = None;
                panel.dropdown = (!open).then_some(id);
                cx.notify();
            },
        ));
        let control = div()
            .debug_selector(move || format!("{id}-{label}"))
            .child(trigger);
        control.when(open, |d| {
            let mut menu = div()
                .id("select-menu")
                .max_h(self.menu_height)
                .overflow_y_scroll()
                .occlude()
                .w(px(SELECT_WIDTH))
                .p_1()
                .bg(t.bg)
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .shadow_lg();
            for &(key, label, value) in options {
                let selected = current == value;
                menu = menu.child(
                    div()
                        .id(key)
                        .debug_selector(move || key.into())
                        .when(selected, |d| {
                            d.debug_selector(move || format!("selected-{id}"))
                        })
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(t.selection).text_color(t.link))
                        .hover(move |s| s.bg(t.hover))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let panel = this.panel.as_mut().unwrap();
                            *field(&mut panel.draft) = value;
                            panel.dropdown = None;
                            cx.notify();
                        })),
                );
            }
            d.child(self.popup(menu, SELECT_WIDTH))
        })
    }
}

impl Viewer {
    pub(super) fn settings_panel(
        &self,
        p: &Panel,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .w_full()
                .flex_none()
        };
        let button = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(if active { t.selection } else { t.code_bg })
                .text_color(if active { t.link } else { t.fg })
                .hover(move |s| s.bg(t.hover))
                .child(label)
        };
        let themes = p.select(
            "theme-select",
            &[
                ("system", "System", None),
                ("light", "Light", Some(false)),
                ("dark", "Dark", Some(true)),
            ],
            p.draft.theme,
            |prefs| &mut prefs.theme,
            t,
            cx,
        );
        let positions = p.select(
            "toast-select",
            &CORNERS,
            p.draft.toast_position,
            |prefs| &mut prefs.toast_position,
            t,
            cx,
        );
        let zoom_button = |id, label, value| {
            button(id, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.panel.as_mut().unwrap().draft.zoom = value;
                cx.notify();
            }))
        };
        let zoom = div()
            .flex()
            .items_center()
            .gap_1()
            .child(zoom_button("zoom-out", "−", p.draft.zoom.step(-10)))
            .child(
                div()
                    .debug_selector(|| "zoom-percent".into())
                    .w(px(54.))
                    .text_center()
                    .child(format!("{}%", p.draft.zoom.0)),
            )
            .child(zoom_button("zoom-in", "+", p.draft.zoom.step(10)))
            .child(zoom_button("zoom-reset", "Reset", Zoom::default()));
        let limit = p.draft.tab_limit.0;
        let limit_button = |id, label, value| {
            button(id, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.panel.as_mut().unwrap().draft.tab_limit = TabLimit(value);
                cx.notify();
            }))
        };
        let tab_limit = div()
            .flex()
            .items_center()
            .gap_1()
            .child(limit_button("tab-shorter", "−", (limit - 1).max(4)))
            .child(div().w(px(54.)).text_center().child(limit.to_string()))
            .child(limit_button("tab-longer", "+", limit.saturating_add(1)))
            .child(limit_button("tab-reset", "Reset", TabLimit::default().0));
        let font_row = |id: &'static str, label, mono: bool, current: &Option<String>| {
            let picker = p.picker.as_ref().filter(|picker| picker.mono == mono);
            let open = picker.is_some();
            let trigger = select_trigger(
                id,
                current.clone().unwrap_or_else(|| "Automatic".into()).into(),
                open,
                t,
            )
            .on_click(cx.listener(move |this, event, window, cx| {
                cx.stop_propagation();
                let panel = this.panel.as_mut().unwrap();
                panel.place_menu(event, window);
                panel.recording = None;
                panel.dropdown = None;
                panel.picker = Some(FontPicker::new(mono, cx.text_system().all_font_names()));
                cx.notify();
            }));
            let control = div().child(trigger).when_some(picker, |d, picker| {
                let count = picker.matches.len() + 1;
                let height = (p.menu_height - px(42.))
                    .min(px(220.))
                    .min(px(30. * count as f32));
                let list = gpui::uniform_list(
                    id,
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let panel = this.panel.as_ref().unwrap();
                        let picker = panel.picker.as_ref().unwrap();
                        let current = if mono {
                            &panel.draft.mono_font
                        } else {
                            &panel.draft.ui_font
                        };
                        range
                            .map(|ix| {
                                let name = ix
                                    .checked_sub(1)
                                    .map(|i| picker.names[picker.matches[i]].1.clone());
                                let selected = &name == current;
                                div()
                                    .id(("font-choice", ix))
                                    .debug_selector(move || format!("font-option-{ix}"))
                                    .when(selected, |d| {
                                        d.debug_selector(|| "selected-font".into())
                                            .bg(t.selection)
                                            .text_color(t.link)
                                    })
                                    .h(px(30.))
                                    .px_2()
                                    .py_1()
                                    .truncate()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(t.hover))
                                    .child(name.clone().unwrap_or_else(|| "Automatic".into()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let Some(panel) = &mut this.panel else { return };
                                        let Some(picker) = panel.picker.take() else {
                                            return;
                                        };
                                        if picker.mono {
                                            panel.draft.mono_font = name.clone();
                                        } else {
                                            panel.draft.ui_font = name.clone();
                                        }
                                        cx.notify();
                                    }))
                            })
                            .collect()
                    }),
                )
                .track_scroll(picker.scroll.clone())
                .h(height)
                .w_full();
                let menu = div()
                    .id("font-menu")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .debug_selector(|| "font-menu".into())
                    .occlude()
                    .w(px(FONT_MENU_WIDTH))
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.border)
                    .rounded_md()
                    .shadow_lg()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .truncate()
                            .border_b_1()
                            .border_color(t.border)
                            .when(picker.query.is_empty(), |d| d.text_color(t.muted))
                            .child(if picker.query.is_empty() {
                                "Type to filter fonts".into()
                            } else {
                                format!("Filter: {}", picker.query)
                            }),
                    )
                    .child(list);
                d.child(p.popup(menu, FONT_MENU_WIDTH))
            });
            row().py_1().child(label).child(control)
        };
        let vim = p.draft.vim;
        let mut body =
            div()
                .id("preferences-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_5()
                .py_2()
                .child(row().py_1().child("Theme").child(themes))
                .child(
                    row()
                        .flex_wrap()
                        .py_1()
                        .child("PDF notification")
                        .child(positions),
                )
                .child(row().py_1().child("Zoom").child(zoom))
                .child(font_row(
                    "ui-font",
                    "Reading & interface font",
                    false,
                    &p.draft.ui_font,
                ))
                .child(font_row(
                    "mono-font",
                    "Source & code font",
                    true,
                    &p.draft.mono_font,
                ))
                .child(row().py_1().child("Tab title length").child(tab_limit))
                .child(row().py_1().child("Vim mode").child(
                    button("vim", if vim { "On" } else { "Off" }, vim).on_click(cx.listener(
                        |this, _, _, cx| {
                            let p = this.panel.as_mut().unwrap();
                            p.recording = None;
                            p.error = None;
                            p.draft.vim = !p.draft.vim;
                            cx.notify();
                        },
                    )),
                ))
                .when(vim, |d| {
                    d.child(div().text_sm().text_color(t.muted).child(
                        "i Insert · R Replace · v / V / Ctrl+V Visual · : Command · Esc Normal",
                    ))
                })
                .child(
                    row()
                        .mt_3()
                        .pt_3()
                        .border_t_1()
                        .border_color(t.border)
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Keybinds"))
                        .child(
                            button("reset-keys", "Reset all", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    let p = this.panel.as_mut().unwrap();
                                    p.draft.keys.clear();
                                    p.recording = None;
                                    p.error = None;
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(t.muted)
                        .mb_2()
                        .child("Click a shortcut, then press its replacement. Esc cancels."),
                );
        let mut labels = Vec::new();
        for (label, _) in &p.commands {
            if !vim && VIM_PAGES.iter().any(|(name, _)| name == label) {
                continue;
            }
            if !labels.contains(label) {
                labels.push(*label);
            }
        }
        for label in labels {
            let mut keys = div().flex().flex_wrap().justify_end().gap_1();
            for (i, (_, id)) in p
                .commands
                .iter()
                .enumerate()
                .filter(|(_, (name, _))| *name == label)
            {
                let recording = p.recording.as_ref() == Some(id);
                let key = p.draft.stroke(id);
                let id = id.clone();
                let selector = format!("bind-{id}");
                keys = keys.child(
                    div()
                        .id(("binding", i))
                        .debug_selector(move || selector.clone())
                        .cursor_pointer()
                        .px_2()
                        .py(px(2.))
                        .border_1()
                        .rounded_md()
                        .border_color(if recording { t.link } else { t.border })
                        .bg(if recording { t.selection } else { t.code_bg })
                        .hover(move |s| s.bg(t.hover))
                        .text_color(if p.draft.keys.contains_key(&id) {
                            t.link
                        } else {
                            t.fg
                        })
                        .child(if recording {
                            "Press keys…".into()
                        } else {
                            display_key(key)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let p = this.panel.as_mut().unwrap();
                            p.recording = Some(id.clone());
                            p.error = None;
                            cx.notify();
                        })),
                );
            }
            body = body.child(row().py_1().child(label).child(keys));
        }
        div()
            .absolute()
            .inset_0()
            .size_full()
            .occlude()
            .id("settings-overlay")
            .bg(gpui::rgba(0x10152070))
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .child(
                div()
                    .id("settings-panel")
                    .debug_selector(|| "settings-panel".into())
                    .flex()
                    .flex_col()
                    .w(px(510.))
                    .max_w_full()
                    .h(px(720.))
                    .max_h_full()
                    .rounded_xl()
                    .shadow_lg()
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(14.))
                    .child(
                        row()
                            .px_5()
                            .py_3()
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-version".into())
                                    .text_sm()
                                    .text_color(t.muted)
                                    .child(current_build_label()),
                            ),
                    )
                    .child(body)
                    .when_some(p.error.clone(), |d, msg| {
                        d.child(div().px_5().text_color(t.caution).child(msg))
                    })
                    .child(
                        row()
                            .justify_end()
                            .border_t_1()
                            .border_color(t.border)
                            .py_3()
                            .px_5()
                            .child(button("cancel-settings", "Cancel", false).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.panel = None;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                button("save-settings", "Save", true).on_click(
                                    cx.listener(|this, _, _, cx| this.apply_settings(cx)),
                                ),
                            ),
                    ),
            )
            .when(p.dropdown.is_some() || p.picker.is_some(), |d| {
                // Deferred menus paint above this shield. Consume the dismissal event
                // before it can activate or scroll a setting underneath.
                d.child(
                    div()
                        .id("menu-shield")
                        .absolute()
                        .inset_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_menu(cx)))
                        .on_scroll_wheel(cx.listener(|this, _, _, cx| this.dismiss_menu(cx))),
                )
            })
    }

    fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.panel {
            panel.dropdown = None;
            panel.picker = None;
            cx.notify();
        }
    }
}

fn build_label(version: &str, release: bool) -> String {
    if release {
        format!("v{version}")
    } else {
        "preview build".into()
    }
}

fn current_build_label() -> String {
    build_label(
        env!("CARGO_PKG_VERSION"),
        env!("MDVIEW_BUILD_RELEASE") == "1",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_label_shows_version_for_release_and_preview_otherwise() {
        assert_eq!(build_label("0.4.0", true), "v0.4.0");
        assert_eq!(build_label("0.4.0", false), "preview build");
        assert_eq!(
            current_build_label(),
            if env!("MDVIEW_BUILD_RELEASE") == "1" {
                format!("v{}", env!("CARGO_PKG_VERSION"))
            } else {
                "preview build".to_string()
            }
        );
    }

    #[test]
    fn zoom_range_and_config_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for percent in [0, 40, 50, 60, 95, 100, 110, 200, 210, 65586] {
            std::fs::write(&path, format!(r#"{{"zoom":{percent}}}"#)).unwrap();
            let expected = match percent {
                50 | 60 | 110 | 200 => percent,
                _ => 100,
            };
            assert_eq!(
                i32::from(Preferences::read(Some(path.clone())).zoom.0),
                expected
            );
        }
        assert_eq!(Zoom(50).step(-10), Zoom(50));
        assert_eq!(Zoom(200).step(10), Zoom(200));
        assert_eq!(Zoom(110).step(-10), Zoom::default());
    }

    #[test]
    fn vim_page_shortcuts_respect_existing_bindings() {
        assert!(allowed_for("ctrl-k", "ctrl-k"));
        assert!(!allowed_for("ctrl-s", "ctrl-k"));
        for key in ["j", "ctrl-d", "ctrl-f", "ctrl-r", "ctrl-["] {
            assert!(!allowed_for("ctrl-j", key), "{key}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"keybinds":{"ctrl-s":"ctrl-j"}}"#).unwrap();
        let prefs = Preferences::read(Some(path));
        assert_eq!(prefs.stroke("ctrl-s"), "ctrl-j");
        assert_eq!(display_key(prefs.stroke("ctrl-j")), "Unbound");
    }

    #[test]
    fn settings_validate_shortcuts() {
        for key in ["ctrl-d", "alt-q", "ctrl-shift-s", "f1", "f24", "ctrl--"] {
            assert!(allowed(key), "{key}");
        }
        for key in [
            "",
            "-",
            "d",
            "shift-j",
            "ctrl-a",
            "ctrl-z",
            "ctrl-v",
            "ctrl-shift-left",
            "ctrl-backspace",
            "ctrl-delete",
            "ctrl-escape",
            "ctrl-d ctrl-e",
            "f0",
            "f25",
        ] {
            assert!(!allowed(key), "{key}");
        }
        assert_eq!(display_key("ctrl--"), "Ctrl+-");
        assert_eq!(display_key("ctrl-shift-tab"), "Ctrl+Shift+Tab");
    }

    #[test]
    fn new_shortcuts_preserve_existing_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"keybinds":{"ctrl-e":"ctrl-2","ctrl-n":"ctrl-e","ctrl-s":"f7","ctrl-o":"ctrl--","ctrl-w":"ctrl-="}}"#,
        )
        .unwrap();
        let prefs = Preferences::read(Some(path));
        assert_eq!(prefs.stroke("ctrl-e"), "ctrl-2");
        assert_eq!(prefs.stroke("ctrl-2"), "ctrl-n");
        assert_eq!(prefs.stroke("ctrl-s"), "f7");
        assert_eq!(prefs.stroke("ctrl--"), "ctrl-o");
        assert_eq!(prefs.stroke("ctrl-="), "ctrl-w");
    }

    #[test]
    fn settings_invalid_json_or_conflicts_preserve_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let read = || Preferences::read(Some(path.clone()));
        let defaults = read();
        for raw in [
            "{",
            r#"{"keybinds":{"ctrl-e":"ctrl-n"}}"#,
            r#"{"keybinds":{"ctrl-s":"a"}}"#,
        ] {
            std::fs::write(&path, raw).unwrap();
            assert_eq!(read(), defaults);
        }
        assert!(Preferences::default().save().is_err());
    }

    #[test]
    fn tab_title_limit_validates_saved_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (value, expected) in [(3, 30), (4, 4), (255, 255), (256, 30)] {
            std::fs::write(&path, format!(r#"{{"tab_title_limit":{value}}}"#)).unwrap();
            assert_eq!(Preferences::read(Some(path.clone())).tab_limit.0, expected);
        }
    }

    #[test]
    fn tab_titles_count_graphemes_and_include_the_dots_in_the_limit() {
        let mut prefs = Preferences::default();
        let label = |s: &str| prefs.tab_label(&s.to_owned().into()).to_string();
        assert_eq!(label("doc.md"), "doc.md");
        assert_eq!(label(&"a".repeat(30)), "a".repeat(30));
        assert_eq!(label(&"a".repeat(31)), format!("{}...", "a".repeat(27)));
        prefs.tab_limit = TabLimit(4);
        assert_eq!(prefs.tab_label(&"é.md".into()).as_ref(), "é.md");
        assert_eq!(prefs.tab_label(&"👩‍💻x.md".into()).as_ref(), "👩‍💻...");
    }
}

#[test]
fn font_preferences_round_trip_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut prefs = Preferences::read(Some(path.clone()));
    prefs.ui_font = Some("Noto Serif".into());
    prefs.mono_font = Some("Fira Code".into());
    prefs.save().unwrap();
    assert_eq!(Preferences::read(Some(path.clone())), prefs);
    prefs.ui_font = None;
    prefs.save().unwrap();
    assert_eq!(Preferences::read(Some(path)), prefs);
}

#[test]
fn font_search_edits_only_the_filter_and_save_reloads_changed_families() {
    use gpui::TestAppContext;
    let dir = tempfile::tempdir().unwrap();
    let cx = Box::leak(Box::new(TestAppContext::single()));
    let (v, cx) = cx.add_window_view(|window, cx| {
        Viewer::new(
            vec![],
            Fonts {
                ui: "original".into(),
                mono: "code".into(),
            },
            window,
            cx,
        )
    });
    v.update(cx, |v, cx| {
        v.prefs = Preferences::read(Some(dir.path().join("prefs.json")));
        v.open_settings(cx);
        v.panel.as_mut().unwrap().picker = Some(FontPicker::new(false, vec!["Noto Sans".into()]));
    });
    cx.simulate_keystrokes("ctrl-a ctrl-space alt-f cmd-v");
    v.update(cx, |v, _| {
        assert_eq!(v.panel.as_ref().unwrap().picker.as_ref().unwrap().query, "");
    });
    for mono in [false, true] {
        v.update(cx, |v, cx| {
            let panel = v.panel.as_mut().unwrap();
            panel.picker.as_mut().unwrap().mono = mono;
            cx.notify();
        });
        cx.run_until_parked();
        let choice = cx.debug_bounds("font-option-1").unwrap();
        assert!(cx.debug_bounds("selected-font").unwrap().top() < choice.top());
        cx.simulate_click(choice.center(), Default::default());
        v.update(cx, |v, cx| {
            let panel = v.panel.as_mut().unwrap();
            assert!(panel.picker.is_none());
            assert_eq!(panel.draft.mono_font.is_some(), mono);
            assert_eq!(panel.draft.ui_font.is_some(), !mono);
            panel.picker = Some(FontPicker::new(mono, vec!["Noto Sans".into()]));
            cx.notify();
        });
        cx.run_until_parked();
        let automatic = cx.debug_bounds("font-option-0").unwrap();
        cx.simulate_click(automatic.center(), Default::default());
        v.update(cx, |v, cx| {
            let panel = v.panel.as_mut().unwrap();
            assert_eq!(panel.draft, v.prefs);
            panel.picker = Some(FontPicker::new(mono, vec!["Noto Sans".into()]));
            cx.notify();
        });
    }
    cx.simulate_keystrokes("escape");
    cx.simulate_resize(gpui::size(px(600.), px(400.)));
    let trigger = cx.debug_bounds("ui-font").unwrap();
    // At the exact midpoint, prefer opening below the button.
    cx.simulate_click(point(trigger.center().x, px(200.)), Default::default());
    let scroll = v.update(cx, |v, cx| {
        let panel = v.panel.as_mut().unwrap();
        assert!(panel.picker.is_some());
        assert!(!panel.above);
        assert_eq!(panel.menu_height, px(162.));
        let names = (0..100).map(|i| format!("Noto {i:02}")).collect();
        let picker = FontPicker::new(false, names);
        let scroll = picker.scroll.clone();
        scroll.scroll_to_item_strict(50, gpui::ScrollStrategy::Top);
        panel.picker = Some(picker);
        cx.notify();
        scroll
    });
    cx.run_until_parked();
    let menu = cx.debug_bounds("font-menu").unwrap();
    assert_eq!(menu.top(), trigger.bottom());
    assert!(menu.bottom() <= px(400.));
    // The list fills the remaining space after reserving the filter and border.
    assert_eq!(
        scroll.0.borrow().last_item_size.unwrap().item.height,
        px(120.)
    );
    cx.simulate_click(
        point(menu.center().x, menu.top() + px(12.)),
        Default::default(),
    );
    assert_eq!(
        scroll.0.borrow().last_item_size.unwrap().contents.height,
        px(3030.)
    );
    let scroll_y = || scroll.0.borrow().base_handle.offset().y;
    assert_eq!(scroll_y(), px(-1500.));
    assert!(cx.debug_bounds("font-option-99").is_none());
    cx.simulate_keystrokes("n");
    assert_eq!(scroll_y(), px(0.));
    cx.simulate_keystrokes("o t o space 9");
    v.update(cx, |v, _| {
        let picker = v.panel.as_ref().unwrap().picker.as_ref().unwrap();
        assert_eq!(picker.matches.len(), 10);
        assert_eq!(picker.names[picker.matches[0]].1, "Noto 90");
    });
    cx.simulate_keystrokes("backspace backspace backspace backspace space x backspace left");
    v.update(cx, |v, cx| {
        assert_eq!(
            v.panel.as_ref().unwrap().picker.as_ref().unwrap().query,
            "no "
        );
        v.settings_key(&Keystroke::parse("escape").unwrap(), cx);
        assert!(v.panel.as_ref().unwrap().picker.is_none());
        v.apply_settings(cx);
        assert_eq!(v.fonts.ui.as_ref(), "original");
        for mono in [false, true] {
            v.open_settings(cx);
            let draft = &mut v.panel.as_mut().unwrap().draft;
            if mono {
                draft.mono_font = Some("missing mono".into());
            } else {
                draft.ui_font = Some("missing ui".into());
            }
            v.fonts.ui = "sentinel".into();
            v.apply_settings(cx);
            assert_ne!(v.fonts.ui.as_ref(), "sentinel");
            assert_eq!(v.fonts.ui, crate::pick_fonts(cx).ui);
        }
    });
}

#[test]
fn global_keybind_conflict_resets_seen_before_vim_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    // Aborted global remap to ctrl-j must not disable Vim's default ctrl-j.
    std::fs::write(
        &path,
        r#"{"keybinds": {"ctrl-e": "ctrl-j", "ctrl-s": "ctrl-j"}}"#,
    )
    .unwrap();
    let prefs = Preferences::read(Some(path.clone()));
    assert_eq!(prefs.stroke("ctrl-j"), "ctrl-j");

    // Aborted global remap must still check VIM_PAGES against later global defaults (ctrl-q).
    std::fs::write(
        &path,
        r#"{"keybinds": {"ctrl-e": "ctrl-n", "ctrl-j": "ctrl-q"}}"#,
    )
    .unwrap();
    let prefs = Preferences::read(Some(path));
    assert_eq!(prefs.stroke("ctrl-j"), "");
}
