//! The Keyboard Shortcuts tab, as the Swift `KeybindingsSurface` draws it:
//! every command with its shortcut, search by name or by pressing the keys,
//! click a shortcut to record a new one, conflicts flagged, reset per
//! command, and shortcuts that run a command line in the terminal. Every
//! change is saved into `keybinding_overrides` (or `custom_keybindings`),
//! and `commands::rebind_on_change` binds it right away.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Context, Entity, FocusHandle, Focusable as _, FontWeight,
    Keystroke, KeystrokeEvent, MouseButton, SharedString, Subscription, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::keybindings::{self, Builtin, Platform, Shortcut, BUILTINS, UNBOUND};
use impulse_kit::settings::CustomKeybinding;

use crate::settings::store::SettingsStore;
use crate::settings::view::{add_button, icon_button, mono_field, set_unless_editing, MONO_FONT};
use crate::workbench::chrome::{chrome_button, hsla, icon, tooltip, ButtonKind, ChromeCheckbox};
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

/// What the next key press is recorded for.
const SEARCH: &str = "search";

/// Sidebar category selection for Keyboard Shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShortcutCategory {
    All,
    Group(&'static str),
    Custom,
}

impl ShortcutCategory {
    fn all_entries() -> Vec<Self> {
        let mut out = vec![Self::All];
        for b in BUILTINS {
            let entry = Self::Group(b.category);
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
        out.push(Self::Custom);
        out
    }

    fn title(self) -> &'static str {
        match self {
            Self::All => "All Shortcuts",
            Self::Group(name) => name,
            Self::Custom => "Run in Terminal",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::All => "keyboard",
            Self::Group("Tabs") => "layers",
            Self::Group("Panes") => "columns-2",
            Self::Group("Blocks") => "square-terminal",
            Self::Group("Terminal") => "terminal",
            Self::Group("Editor") => "file-code",
            Self::Group("Navigation") => "command",
            Self::Group("Git") => "git-branch",
            Self::Group("Font") => "wrap-text",
            Self::Group("App") => "sliders-horizontal",
            Self::Group(_) => "keyboard",
            Self::Custom => "play",
        }
    }
}

/// Shortcuts that can't be changed: on the Mac the standard menu items
/// (and the Window menu's Tab 1 to 9), elsewhere the editing keys every
/// text field and the editor keep, Quit and Tab 1 to 9. A command given one is flagged.
fn fixed_shortcuts() -> Vec<(String, String)> {
    let fixed: &[(&str, &str)] = if cfg!(target_os = "macos") {
        &[
            ("Hide Impulse", "Cmd+H"),
            ("Hide Others", "Alt+Cmd+H"),
            ("Quit Impulse", "Cmd+Q"),
            ("Open\u{2026}", "Cmd+O"),
            ("Close Window", "Shift+Cmd+W"),
            ("Undo", "Cmd+Z"),
            ("Redo", "Shift+Cmd+Z"),
            ("Cut", "Cmd+X"),
            ("Paste and Match Style", "Alt+Shift+Cmd+V"),
            ("Select All", "Cmd+A"),
            ("Minimize", "Cmd+M"),
            ("Impulse Help", "Shift+Cmd+?"),
        ]
    } else {
        &[
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Shift+Z"),
            ("Cut", "Ctrl+X"),
            ("Select All", "Ctrl+A"),
            ("Quit Impulse", "Ctrl+Shift+Q"),
            ("Close Window", "Alt+F4"),
        ]
    };
    let mut out: Vec<(String, String)> = fixed
        .iter()
        .map(|(name, key)| (name.to_string(), key.to_string()))
        .collect();
    let platform = impulse_kit::keybindings::Platform::current();
    out.extend((1..=9).filter_map(|n| {
        let key = impulse_kit::menus::fixed_shortcut(impulse_kit::menus::Fixed::Tab(n), platform)?;
        Some((format!("Tab {n}"), key))
    }));
    const PANELS: [&str; 6] = [
        "Workspaces & Tasks",
        "Files",
        "Git Changes",
        "Git History",
        "Search",
        "Agent Activity",
    ];
    out.extend((1..=6u8).filter_map(|n| {
        let key = impulse_kit::menus::fixed_shortcut(
            impulse_kit::menus::Fixed::SidebarPanel(n),
            platform,
        )?;
        Some((format!("Sidebar: {}", PANELS[n as usize - 1]), key))
    }));
    out
}

/// The command line a custom shortcut runs, as typed.
fn command_line(custom: &CustomKeybinding) -> String {
    let shell = impulse_kit::shell::login::default_shell_type();
    std::iter::once(custom.command.trim().to_string())
        .chain(
            custom
                .args
                .iter()
                .map(|a| impulse_kit::shell::quoting::quoted(a, shell)),
        )
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The shortcut a key press makes; `None` for a key that can't be one.
fn shortcut_from(keystroke: &Keystroke) -> Option<Shortcut> {
    let key = keystroke.key.as_str();
    // Forward delete would read as Backspace ("delete" in Impulse's names).
    if key.is_empty()
        || matches!(
            key,
            "shift" | "control" | "alt" | "platform" | "function" | "capslock" | "delete" | "fn"
        )
    {
        return None;
    }
    let m = &keystroke.modifiers;
    let shortcut = Shortcut {
        ctrl: m.control,
        alt: m.alt,
        shift: m.shift,
        cmd: m.platform,
        key: Shortcut::parse(key)?.key,
    };
    // Only what can be bound.
    gpui_kit::Keystroke::parse(&shortcut.gpui())
        .is_ok()
        .then_some(shortcut)
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|n| n.parse::<u32>().ok())
        .is_some_and(|n| (1..=12).contains(&n))
}

/// A row of the Run in Terminal list.
struct CustomRow {
    name: Entity<InputState>,
    command: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

pub struct KeybindingsView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    search: Entity<InputState>,
    category: ShortcutCategory,
    only_modified: bool,
    only_conflicts: bool,
    /// The shortcut typed into the search (display form).
    key_filter: Option<String>,
    /// What the next key press is recorded for: a command id, "custom:N",
    /// or "search".
    recording: Option<String>,
    /// Why the last key pressed while recording wasn't taken; recording
    /// goes on.
    notice: Option<String>,
    custom: Vec<CustomRow>,
    _subscriptions: Vec<Subscription>,
}

impl KeybindingsView {
    pub fn new(palette: ChromePalette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search commands")
                // A search field's placeholder, as NSSearchField draws it.
                .placeholder_color(Some(crate::workbench::chrome::hsla(palette.text_secondary)))
                .clean_on_escape()
        });
        let view = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.observe_global_in::<SettingsStore>(window, |view, window, cx| {
                view.sync(window, cx);
                cx.notify();
            }),
            // The keyboard moving elsewhere stops recording.
            cx.on_blur(&focus, window, |view, _, cx| {
                if view.recording.take().is_some() {
                    cx.notify();
                }
            }),
            // While recording, the next key press is the shortcut, before
            // any binding sees it.
            cx.intercept_keystrokes(move |event, window, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |view, cx| view.intercept(event, window, cx));
                }
            }),
        ];
        let mut view = KeybindingsView {
            palette,
            focus,
            search,
            category: ShortcutCategory::All,
            only_modified: false,
            only_conflicts: false,
            key_filter: None,
            recording: None,
            notice: None,
            custom: Vec::new(),
            _subscriptions: subscriptions,
        };
        view.sync(window, cx);
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let custom = SettingsStore::get(cx).custom_keybindings.clone();
        self.custom.truncate(custom.len());
        while self.custom.len() < custom.len() {
            let index = self.custom.len();
            let name = crate::settings::view::text_input("Name", window, cx);
            let command = crate::settings::view::text_input("Command", window, cx);
            let commit = |state: &Entity<InputState>,
                          cx: &mut Context<Self>,
                          apply: fn(&mut CustomKeybinding, String)| {
                cx.subscribe(state, move |_, state, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = state.read(cx).value().to_string();
                        SettingsStore::update(cx, |s| {
                            if let Some(c) = s.custom_keybindings.get_mut(index) {
                                apply(c, text);
                            }
                        });
                    }
                })
            };
            let subscriptions = vec![
                commit(&name, cx, |c, text| c.name = text),
                // The whole command line, kept as typed (the shell reads it).
                commit(&command, cx, |c, text| {
                    let line = text.trim().to_string();
                    if line != command_line(c) {
                        c.command = line;
                        c.args = Vec::new();
                    }
                }),
            ];
            self.custom.push(CustomRow {
                name,
                command,
                _subscriptions: subscriptions,
            });
        }
        for (row, binding) in self.custom.iter().zip(&custom) {
            set_unless_editing(&row.name, &binding.name, window, cx);
            set_unless_editing(&row.command, &command_line(binding), window, cx);
        }
    }

    // MARK: Recording

    fn start_recording(&mut self, target: String, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = if self.recording.as_deref() == Some(target.as_str()) {
            None
        } else {
            Some(target)
        };
        self.notice = None;
        // Recording takes the keyboard from text fields and other panes.
        if self.recording.is_some() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn intercept(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording.is_none() {
            return;
        }
        if !self.focus.is_focused(window) {
            self.recording = None;
            cx.notify();
            return;
        }
        cx.stop_propagation();
        self.record(&event.keystroke, cx);
        cx.notify();
    }

    /// Esc cancels; Backspace alone removes the shortcut; anything with a
    /// key becomes it. A key that can't be a shortcut is refused with the
    /// reason, and recording goes on.
    fn record(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(target) = self.recording.clone() else {
            return;
        };
        let m = &keystroke.modifiers;
        let plain = !m.control && !m.alt && !m.shift && !m.platform;
        let platform = Platform::current();
        if keystroke.key == "escape" && plain {
            self.recording = None;
            return;
        }
        if target == SEARCH {
            self.key_filter = shortcut_from(keystroke).map(|s| s.display(platform));
            self.recording = None;
            return;
        }
        if keystroke.key == "backspace" && plain {
            set_shortcut(None, &target, cx);
            self.recording = None;
            return;
        }
        let Some(shortcut) = shortcut_from(keystroke) else {
            self.notice = Some("That key can't be used in a shortcut".into());
            return;
        };
        // A plain key (or Shift + key) would swallow that character
        // everywhere you type; only function keys stand alone.
        if !(m.control || m.alt || m.platform) && !is_function_key(&shortcut.key) {
            let keys = shortcut.display(platform);
            self.notice = Some(if cfg!(target_os = "macos") {
                format!(
                    "{keys} needs \u{2318}, \u{2303} or \u{2325} (only F1\u{2013}F12 work alone)"
                )
            } else {
                format!("{keys} needs Ctrl, Alt or Super (only F1\u{2013}F12 work alone)")
            });
            return;
        }
        set_shortcut(Some(shortcut), &target, cx);
        self.recording = None;
    }

    // MARK: Model

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    fn is_searching(&self, cx: &App) -> bool {
        !self.query(cx).is_empty() || self.key_filter.is_some()
    }

    fn has_conflict(
        own: &str,
        shown: Option<&String>,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> bool {
        shown
            .and_then(|key| conflicts.get(key))
            .is_some_and(|list| list.iter().any(|other| other != own))
    }

    /// Commands shown, in their categories.
    fn groups(
        &self,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        cx: &App,
    ) -> Vec<(&'static str, Vec<(usize, &'static Builtin)>)> {
        let overrides = &SettingsStore::get(cx).keybinding_overrides;
        let platform = Platform::current();
        let query = self.query(cx);
        let searching = self.is_searching(cx);
        if !searching && self.category == ShortcutCategory::Custom {
            return Vec::new();
        }
        let mut groups: Vec<(&'static str, Vec<(usize, &'static Builtin)>)> = Vec::new();
        for (index, binding) in BUILTINS.iter().enumerate() {
            if !searching {
                if let ShortcutCategory::Group(selected_cat) = self.category {
                    if binding.category != selected_cat {
                        continue;
                    }
                }
            }
            if self.only_modified && !overrides.contains_key(binding.id) {
                continue;
            }
            let shown_opt = keybindings::display_for(binding.id, overrides, platform);
            if self.only_conflicts && !Self::has_conflict(binding.id, shown_opt.as_ref(), conflicts)
            {
                continue;
            }
            let shown = shown_opt.unwrap_or_default();
            if self.key_filter.as_ref().is_some_and(|k| *k != shown) {
                continue;
            }
            if !query.is_empty() {
                let matches = binding.description.to_lowercase().contains(&query)
                    || binding.id.contains(&query)
                    || binding.category.to_lowercase().contains(&query)
                    || shown.to_lowercase().contains(&query);
                if !matches {
                    continue;
                }
            }
            match groups.iter_mut().find(|(c, _)| *c == binding.category) {
                Some((_, items)) => items.push((index, binding)),
                None => groups.push((binding.category, vec![(index, binding)])),
            }
        }
        groups
    }

    fn modified_count(&self, category: ShortcutCategory, cx: &App) -> usize {
        let settings = SettingsStore::get(cx);
        match category {
            ShortcutCategory::All => {
                settings.keybinding_overrides.len() + settings.custom_keybindings.len()
            }
            ShortcutCategory::Group(cat) => BUILTINS
                .iter()
                .filter(|b| b.category == cat && settings.keybinding_overrides.contains_key(b.id))
                .count(),
            ShortcutCategory::Custom => settings.custom_keybindings.len(),
        }
    }

    fn total_conflicts(
        &self,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        cx: &App,
    ) -> usize {
        let settings = SettingsStore::get(cx);
        let platform = Platform::current();
        let builtin_count = BUILTINS
            .iter()
            .filter(|b| {
                let shown =
                    keybindings::display_for(b.id, &settings.keybinding_overrides, platform);
                Self::has_conflict(b.id, shown.as_ref(), conflicts)
            })
            .count();
        let custom_count = settings
            .custom_keybindings
            .iter()
            .enumerate()
            .filter(|(i, c)| {
                let shown = Shortcut::parse(&c.key).map(|s| s.display(platform));
                Self::has_conflict(&format!("custom:{i}"), shown.as_ref(), conflicts)
            })
            .count();
        builtin_count + custom_count
    }

    /// Shared shortcuts (by display form), including the ones that can't
    /// be changed.
    fn conflicts(&self, cx: &App) -> std::collections::BTreeMap<String, Vec<String>> {
        let settings = SettingsStore::get(cx);
        let extra: Vec<(String, String)> = settings
            .custom_keybindings
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("custom:{i}"), c.key.clone()))
            .chain(
                fixed_shortcuts()
                    .into_iter()
                    .enumerate()
                    .map(|(i, (_, key))| (format!("fixed:{i}"), key)),
            )
            .collect();
        keybindings::conflicts(&settings.keybinding_overrides, &extra, Platform::current())
    }

    fn display_name(id: &str, cx: &App) -> String {
        if let Some(index) = id
            .strip_prefix("custom:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            return SettingsStore::get(cx)
                .custom_keybindings
                .get(index)
                .map(|c| {
                    if c.name.is_empty() {
                        "Custom shortcut".to_string()
                    } else {
                        c.name.clone()
                    }
                })
                .unwrap_or_else(|| id.to_string());
        }
        if let Some(index) = id
            .strip_prefix("fixed:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            if let Some((name, _)) = fixed_shortcuts().get(index) {
                return format!("{name} (can't be changed)");
            }
        }
        keybindings::builtin(id)
            .map(|b| b.description.to_string())
            .unwrap_or_else(|| id.to_string())
    }

    // MARK: Drawing

    fn sidebar(
        &self,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let searching = self.is_searching(cx);
        let has_query = !self.search.read(cx).value().is_empty();
        let recording_search = self.recording.as_deref() == Some(SEARCH);
        let conflict_count = self.total_conflicts(conflicts, cx);
        let mut categories = div().flex().flex_col().gap(px(2.));
        for (index, category) in ShortcutCategory::all_entries().into_iter().enumerate() {
            let selected = !searching && self.category == category;
            let modified = self.modified_count(category, cx);
            categories = categories.child(
                div()
                    .id(("kb-category", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(px(metrics::RADIUS))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(hsla(p.selection)))
                    .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.category = category;
                        if !view.query(cx).is_empty() {
                            view.search
                                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        }
                        view.key_filter = None;
                        cx.notify();
                    }))
                    .child(icon(
                        category.icon(),
                        13.,
                        if selected { p.accent } else { p.text_secondary },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.5))
                            .text_color(hsla(p.text))
                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(category.title()),
                    )
                    .when(modified > 0 && category != ShortcutCategory::All, |d| {
                        d.child(
                            div()
                                .id(("kb-modified-count", index))
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(hsla(p.accent))
                                .child(modified.to_string()),
                        )
                    }),
            );
        }
        let conflict_label: SharedString = if conflict_count > 0 {
            format!("Only conflicts ({conflict_count})").into()
        } else {
            "Only conflicts".into()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .w(px(210.))
            .flex_none()
            .h_full()
            .p(px(12.))
            .bg(hsla(p.panel))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(28.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .mb(px(6.))
                    .rounded(px(metrics::RADIUS))
                    .bg(hsla(p.raised))
                    .border_1()
                    .border_color(hsla(
                        if self.search.read(cx).focus_handle(cx).is_focused(window) {
                            p.focus_ring
                        } else {
                            p.raised
                        },
                    ))
                    .child(icon("search", 12., p.text_tertiary))
                    .children(self.key_filter.clone().map(|filter| {
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.accent))
                                    .child(filter),
                            )
                            .child(
                                div()
                                    .id("clear-key-filter")
                                    .role(gpui_kit::Role::Button)
                                    .aria_label("Clear key filter")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(18.))
                                    .rounded(px(metrics::RADIUS_SMALL))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(p.hover)))
                                    .tooltip(tooltip("Clear key filter"))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.key_filter = None;
                                        cx.notify();
                                    }))
                                    .child(icon("x", 10., p.text_tertiary)),
                            )
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .child(Input::new(&self.search).appearance(false).small()),
                    )
                    .when(has_query, |d| {
                        d.child(
                            div()
                                .id("clear-keybindings-search")
                                .role(gpui_kit::Role::Button)
                                .aria_label("Clear search")
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(18.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .cursor_pointer()
                                .hover(|s| s.bg(hsla(p.hover)))
                                .tooltip(tooltip("Clear search"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.search
                                        .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                                    cx.notify();
                                }))
                                .child(icon("x", 10., p.text_tertiary)),
                        )
                    }),
            )
            .child(
                div()
                    .id("search-by-keys")
                    .flex_none()
                    .mb(px(8.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| {
                            cx.stop_propagation();
                            view.start_recording(SEARCH.into(), window, cx);
                        }),
                    )
                    .child(
                        chrome_button(
                            "search-by-keys-button",
                            if recording_search {
                                "Press keys\u{2026}"
                            } else {
                                "Search by keys"
                            },
                            Some("keyboard"),
                            if recording_search {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Secondary
                            },
                            false,
                            &self.palette,
                        )
                        .w_full()
                        .justify_center(),
                    ),
            )
            .child(
                div()
                    .id("keybindings-categories")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(categories),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(6.))
                    .pt(px(6.))
                    .child(
                        ChromeCheckbox::new("keybindings-only-modified")
                            .checked(self.only_modified)
                            .label("Only modified")
                            .small()
                            .label_style(11.5, p.text_secondary)
                            .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                view.only_modified = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        ChromeCheckbox::new("keybindings-only-conflicts")
                            .checked(self.only_conflicts)
                            .label(conflict_label)
                            .small()
                            .label_style(11.5, p.text_secondary)
                            .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                view.only_conflicts = *checked;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// The recorded (or recording) shortcut; click to record.
    fn chip(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        target: String,
        shortcut: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let recording = self.recording.as_deref() == Some(target.as_str());
        let notice = recording
            .then(|| self.notice.clone())
            .flatten()
            .map(|n| format!("{n}. Press other keys (esc cancels)"));
        let unbound = shortcut.is_none();
        let text = notice.clone().unwrap_or_else(|| {
            if recording {
                if cfg!(target_os = "macos") {
                    "Press keys\u{2026} (\u{232b} removes, esc cancels)".into()
                } else {
                    "Press keys\u{2026} (Backspace removes, Esc cancels)".into()
                }
            } else {
                shortcut.unwrap_or_else(|| "Unbound".into())
            }
        });
        let color = if notice.is_some() {
            p.warning
        } else if recording {
            p.accent
        } else if unbound {
            p.text_tertiary
        } else {
            p.text
        };
        let hover_bg = hsla(p.raised.mix(p.text, 0.06));
        let hover_border = hsla(p.hairline_strong);
        div()
            .id(id)
            .role(gpui_kit::Role::Button)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(8.))
            .min_w(px(70.))
            .min_h(px(24.))
            .rounded(px(5.))
            .border_1()
            .cursor_pointer()
            .bg(hsla(if recording {
                p.accent.opacity(0.14)
            } else {
                p.raised
            }))
            .border_color(hsla(if recording { p.accent } else { p.hairline }))
            .when(!recording, |d| {
                d.hover(move |s| s.bg(hover_bg).border_color(hover_border))
            })
            .text_color(hsla(color))
            .when(recording || unbound, |d| d.text_size(px(11.5)))
            .when(!(recording || unbound), |d| {
                d.font_family(MONO_FONT)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
            })
            .tooltip(|window, cx| {
                Tooltip::new("Click, then press the new shortcut").build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.start_recording(target.clone(), window, cx);
                }),
            )
            .child(text)
    }

    fn conflict_badge(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        own: &str,
        shown: Option<&String>,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        cx: &App,
    ) -> Option<AnyElement> {
        let others: Vec<String> = conflicts
            .get(shown?)?
            .iter()
            .filter(|other| *other != own)
            .map(|other| Self::display_name(other, cx))
            .collect();
        if others.is_empty() {
            return None;
        }
        let help: SharedString = format!("Also bound to {}", others.join(", ")).into();
        Some(
            div()
                .id(id)
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                .child(icon("triangle-alert", 12., self.palette.warning))
                .into_any_element(),
        )
    }

    fn command_row(
        &self,
        index: usize,
        binding: &'static Builtin,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let overrides = &SettingsStore::get(cx).keybinding_overrides;
        let shown = keybindings::display_for(binding.id, overrides, Platform::current());
        let modified = overrides.contains_key(binding.id);
        let id = binding.id;
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(6.))
            .child(
                div()
                    .w(px(2.))
                    .h(px(22.))
                    .flex_none()
                    .when(modified, |d| d.bg(hsla(p.accent))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    // SF Pro's and SF Mono's lines at these sizes.
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(15.))
                            .text_color(hsla(p.text))
                            .child(binding.description),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .line_height(px(13.))
                            .text_color(hsla(p.text_tertiary))
                            .child(binding.id),
                    ),
            )
            .children(self.conflict_badge(("conflict", index), id, shown.as_ref(), conflicts, cx))
            .child(self.chip(("chip", index), id.to_string(), shown, cx))
            .child(if modified {
                icon_button(("reset", index), "rotate-ccw", "Reset to default", p)
                    .on_click(move |_, _, cx| {
                        SettingsStore::update(cx, |s| {
                            s.keybinding_overrides.remove(id);
                        })
                    })
                    .into_any_element()
            } else {
                div().size(px(22.)).flex_none().into_any_element()
            })
    }

    fn custom_section(
        &self,
        conflicts: &std::collections::BTreeMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = self.palette.clone();
        let platform = Platform::current();
        let query = self.query(cx);
        let searching = self.is_searching(cx);
        let custom = SettingsStore::get(cx).custom_keybindings.clone();
        let visible_rows: Vec<(usize, &CustomRow, &CustomKeybinding, Option<String>)> = self
            .custom
            .iter()
            .zip(&custom)
            .enumerate()
            .filter_map(|(index, (row, binding))| {
                let target = format!("custom:{index}");
                let shown = Shortcut::parse(&binding.key).map(|s| s.display(platform));
                if self.only_conflicts && !Self::has_conflict(&target, shown.as_ref(), conflicts) {
                    return None;
                }
                if let Some(filter) = &self.key_filter {
                    if shown.as_ref() != Some(filter) {
                        return None;
                    }
                }
                if !query.is_empty() {
                    let matches = binding.name.to_lowercase().contains(&query)
                        || binding.command.to_lowercase().contains(&query)
                        || shown
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(&query));
                    if !matches {
                        return None;
                    }
                }
                Some((index, row, binding, shown))
            })
            .collect();
        let show_section = match self.category {
            ShortcutCategory::Custom => true,
            ShortcutCategory::All => !self.only_conflicts || !visible_rows.is_empty(),
            ShortcutCategory::Group(_) => searching && !visible_rows.is_empty(),
        };
        if !show_section {
            return Vec::new();
        }
        let mut out = vec![
            div()
                .flex()
                .items_center()
                .pt(px(22.))
                .pb(px(4.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(p.text_tertiary))
                        .child(crate::workbench::chrome::tracked("RUN IN TERMINAL")),
                )
                .child(add_button("add-custom", &p).on_click(|_, _, cx| {
                    SettingsStore::update(cx, |s| {
                        s.custom_keybindings.push(CustomKeybinding {
                            name: "New shortcut".into(),
                            ..Default::default()
                        })
                    })
                }))
                .into_any_element(),
            div()
                .pb(px(6.))
                .text_size(px(11.5))
                .text_color(hsla(p.text_secondary))
                .child(
                    "Shortcuts that run a command line in the focused terminal, or in a new \
                     terminal tab when it's busy or the input bar is off.",
                )
                .into_any_element(),
        ];
        for (index, row, _, shown) in visible_rows {
            let target = format!("custom:{index}");
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(6.))
                    .child(mono_field(&row.name).w(px(150.)).flex_none())
                    .child(mono_field(&row.command).flex_1().min_w_0())
                    .children(self.conflict_badge(
                        ("custom-conflict", index),
                        &target,
                        shown.as_ref(),
                        conflicts,
                        cx,
                    ))
                    .child(self.chip(("custom-chip", index), target, shown, cx))
                    .child(
                        icon_button(("remove-custom", index), "trash-2", "Remove", &p).on_click(
                            move |_, _, cx| {
                                SettingsStore::update(cx, |s| {
                                    if index < s.custom_keybindings.len() {
                                        s.custom_keybindings.remove(index);
                                    }
                                })
                            },
                        ),
                    )
                    .into_any_element(),
            );
            out.push(div().h(px(1.)).bg(hsla(p.hairline)).into_any_element());
        }
        out
    }
}

/// Save `shortcut` for `target` (a command id or "custom:N"); `None`
/// removes it. A command's own default is stored as no override.
fn set_shortcut(shortcut: Option<Shortcut>, target: &str, cx: &mut App) {
    SettingsStore::update(cx, |settings| {
        if let Some(index) = target
            .strip_prefix("custom:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            if let Some(custom) = settings.custom_keybindings.get_mut(index) {
                custom.key = shortcut.map(|s| s.text()).unwrap_or_default();
            }
            return;
        }
        let Some(builtin) = keybindings::builtin(target) else {
            return;
        };
        let default = keybindings::default_shortcut(builtin, Platform::current());
        if shortcut == default {
            settings.keybinding_overrides.remove(target);
        } else {
            settings.keybinding_overrides.insert(
                target.to_string(),
                shortcut
                    .map(|s| s.text())
                    .unwrap_or_else(|| UNBOUND.to_string()),
            );
        }
    });
}

impl Render for KeybindingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let conflicts = self.conflicts(cx);
        let searching = self.is_searching(cx);
        let groups = self.groups(&conflicts, cx);
        let custom = self.custom_section(&conflicts, cx);
        let page_title = if searching {
            "Results"
        } else if self.category == ShortcutCategory::All {
            "Keyboard Shortcuts"
        } else {
            self.category.title()
        };
        let mut list = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .px(px(28.))
            .py(px(22.))
            .child(
                div()
                    .pb(px(10.))
                    .text_size(px(18.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child(page_title),
            );
        if groups.is_empty() && custom.is_empty() {
            let empty_text = if self.only_conflicts {
                "No shortcut conflicts.".to_string()
            } else if self.only_modified {
                "No modified shortcuts.".to_string()
            } else if let Some(filter) = &self.key_filter {
                format!("No shortcuts bound to {filter}.")
            } else {
                format!("No shortcuts match \u{201c}{}\u{201d}.", self.query(cx))
            };
            list = list.child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(p.text_secondary))
                    .child(empty_text),
            );
        }
        for (category, items) in groups {
            list = list.child(
                div()
                    .pt(px(14.))
                    .pb(px(4.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text_tertiary))
                    .child(crate::workbench::chrome::tracked(&category.to_uppercase())),
            );
            for (index, binding) in items {
                list = list
                    .child(self.command_row(index, binding, &conflicts, cx))
                    .child(div().h(px(1.)).bg(hsla(p.hairline)));
            }
        }
        list = list.children(custom);
        div()
            .id("keybindings")
            .track_focus(&self.focus)
            .key_context("Keybindings")
            .flex()
            .size_full()
            .bg(hsla(p.content))
            // A click anywhere but the recording chip stops recording.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.recording.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(self.sidebar(&conflicts, window, cx))
            .child(div().w(px(1.)).h_full().flex_none().bg(hsla(p.hairline)))
            .child(
                div()
                    .id("keybindings-list")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scrollbar()
                    .bg(hsla(p.content))
                    .child(list),
            )
    }
}

impl Workbench {
    /// Keyboard Shortcuts as a tab (one per workspace).
    pub(crate) fn open_keybindings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .reveal_tool(|s| matches!(s, Surface::Keybindings(_)), window, cx)
            .is_some()
        {
            return;
        }
        let palette = self.palette.clone();
        let view = cx.new(|cx| KeybindingsView::new(palette, window, cx));
        let index = self.active;
        self.add_tab(index, Surface::Keybindings(view), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keystroke(text: &str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    #[test]
    fn key_presses_become_shortcuts() {
        let s = shortcut_from(&keystroke("ctrl-shift-k")).unwrap();
        assert_eq!(s.text(), "Ctrl+Shift+K");
        assert_eq!(
            shortcut_from(&keystroke("ctrl-enter")).unwrap().key,
            "return"
        );
        assert_eq!(shortcut_from(&keystroke("delete")), None);
        assert!(is_function_key("f5"));
        assert!(!is_function_key("f13"));
        assert!(!is_function_key("a"));
    }

    #[test]
    fn fixed_shortcuts_parse() {
        for (_, key) in fixed_shortcuts() {
            assert!(Shortcut::parse(&key).is_some(), "{key}");
        }
    }
}
