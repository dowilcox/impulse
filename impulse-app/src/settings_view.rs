//! The Settings tab, as the Swift `SettingsSurface` draws it: categories on
//! the left, the settings on the right, search across all of them, a marker
//! on everything changed from its default and a reset per setting. Edits
//! apply immediately through `SettingsStore::update`. Automation (commands
//! on save, file types) and Language Servers are their own pages, as in
//! `SettingsSections.swift`; Advanced links to Keyboard Shortcuts and
//! settings.json.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInputEvent, StepAction};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Context, ElementId, Entity, FocusHandle, Focusable as _,
    FontStyle, FontWeight, SharedString, StyledText, Subscription, TextRun, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba};
use impulse_kit::settings::{
    catalog, Category, CommandOnSave, Control, FileTypeOverride, FormatOnSave, SettingItem,
    Settings,
};
use impulse_kit::theme::ResolvedTheme;
use impulse_lsp::managed::ServerStatus;
use serde_json::{json, Value};

use crate::commands::RunCommand;
use crate::settings_store::SettingsStore;
use crate::workbench::Workbench;
use crate::workbench_chrome::{
    abbreviate_home, chrome_button, chrome_text_field, hsla, icon, segment, segmented, tooltip,
    ButtonKind, ChromeCheckbox,
};
use crate::workspace::Surface;

pub(crate) const MONO_FONT: &str = "JetBrains Mono";

/// One option of a select: the value saved, the label shown.
#[derive(Clone)]
pub(crate) struct Choice {
    pub value: String,
    pub title: SharedString,
}

impl Choice {
    pub fn new(value: impl Into<String>, title: impl Into<SharedString>) -> Self {
        Choice {
            value: value.into(),
            title: title.into(),
        }
    }
}

impl SelectItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

pub(crate) type ChoiceSelect = Entity<SelectState<SearchableVec<Choice>>>;

/// A select over `choices`, `selected` chosen.
pub(crate) fn choice_select(
    choices: Vec<Choice>,
    selected: &str,
    searchable: bool,
    window: &mut Window,
    cx: &mut App,
) -> ChoiceSelect {
    let index = choices
        .iter()
        .position(|c| c.value == selected)
        .map(|row| IndexPath::default().row(row));
    cx.new(|cx| {
        SelectState::new(SearchableVec::new(choices), index, window, cx).searchable(searchable)
    })
}

/// The control behind a catalog setting.
enum Field {
    Number(Entity<InputState>),
    Text(Entity<InputState>),
    Choice(ChoiceSelect),
}

/// A row of Commands on save.
struct CommandRow {
    name: Entity<InputState>,
    pattern: Entity<InputState>,
    line: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// A row of File types.
struct FileTypeRow {
    pattern: Entity<InputState>,
    tab_width: ChoiceSelect,
    indent: ChoiceSelect,
    formatter: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// The Language Servers page: managed and system servers, and npm.
struct Servers {
    managed: Vec<ServerStatus>,
    system: Vec<ServerStatus>,
    npm: bool,
}

/// Filter segment for the Appearance tab's swatch grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThemeFilter {
    All,
    Dark,
    Light,
    Custom,
}

impl ThemeFilter {
    fn label(self) -> &'static str {
        match self {
            ThemeFilter::All => "All",
            ThemeFilter::Dark => "Dark",
            ThemeFilter::Light => "Light",
            ThemeFilter::Custom => "Custom",
        }
    }
}

/// Which slot in Follow System mode the Appearance swatch grid edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppearanceSlot {
    Dark,
    Light,
}

impl AppearanceSlot {
    fn for_system(system_is_light: bool) -> Self {
        if system_is_light {
            Self::Light
        } else {
            Self::Dark
        }
    }
}

/// Apply a swatch choice from the Appearance Studio:
/// - In `system` mode, assigns the theme to the selected `Dark`/`Light` slot.
/// - In `manual` mode, sets `color_scheme` and remembers the theme in the
///   matching polarity slot so `Toggle Light/Dark Theme` recalls it.
fn assign_studio_theme(
    settings: &mut Settings,
    slot: AppearanceSlot,
    chosen_id: String,
    chosen_is_light: bool,
) {
    if settings.appearance_mode == "system" {
        match slot {
            AppearanceSlot::Dark => settings.dark_color_scheme = chosen_id,
            AppearanceSlot::Light => settings.light_color_scheme = chosen_id,
        }
    } else {
        settings.color_scheme = chosen_id.clone();
        if chosen_is_light {
            settings.light_color_scheme = chosen_id;
        } else {
            settings.dark_color_scheme = chosen_id;
        }
    }
}

/// Cached resolved theme shown in the Appearance tab.
#[derive(Clone, Debug)]
struct ThemeEntry {
    id: String,
    resolved: ResolvedTheme,
    is_custom: bool,
}

pub struct SettingsView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    category: Category,
    search: Entity<InputState>,
    only_modified: bool,
    items: Vec<SettingItem>,
    fields: HashMap<&'static str, Field>,
    commands: Vec<CommandRow>,
    file_types: Vec<FileTypeRow>,
    servers: Option<Servers>,
    installing: bool,
    /// What the last install said, and whether it failed.
    install_message: Option<(String, bool)>,
    /// Appearance tab state: cached themes, active theme snapshot, filter
    /// segment, search input, hover preview, and Follow System slot selection.
    themes: Vec<ThemeEntry>,
    active_theme: ResolvedTheme,
    last_color_scheme: String,
    last_appearance_mode: String,
    selected_slot: AppearanceSlot,
    theme_filter: ThemeFilter,
    theme_search: Entity<InputState>,
    hovered_theme: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(palette: ChromePalette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search settings")
                // A search field's placeholder, as NSSearchField draws it.
                .placeholder_color(Some(crate::workbench_chrome::hsla(palette.text_secondary)))
                .clean_on_escape()
        });
        let theme_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter themes\u{2026}")
                .clean_on_escape()
        });
        let mut subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(
                &theme_search,
                |view, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        view.hovered_theme = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let query = view.theme_search.read(cx).value().to_string();
                        if let Some(first) =
                            filter_themes(&view.themes, view.theme_filter, &query).first()
                        {
                            let id = first.id.clone();
                            let is_light = first.resolved.is_light;
                            let slot = view.selected_slot;
                            SettingsStore::update(cx, |s| {
                                assign_studio_theme(s, slot, id, is_light);
                            });
                        }
                    }
                    _ => {}
                },
            ),
            cx.observe_global_in::<SettingsStore>(window, |view, window, cx| {
                view.sync(window, cx);
                cx.notify();
            }),
            cx.observe_global_in::<crate::display_options::SystemAppearance>(
                window,
                |view, window, cx| {
                    view.sync(window, cx);
                    cx.notify();
                },
            ),
            cx.observe_global_in::<crate::theme_watch::ThemeGeneration>(
                window,
                |view, window, cx| {
                    view.reload_themes(window, cx);
                },
            ),
        ];
        let settings = SettingsStore::get(cx).clone();
        let items = catalog();
        let mut fields = HashMap::new();
        for item in &items {
            let key = item.key;
            let field = match &item.control {
                // Decimals show their value as text, with no field.
                Control::Toggle | Control::Decimal { .. } => continue,
                Control::Integer { zero_label, .. } => {
                    let zero_label = zero_label.unwrap_or("");
                    let state = cx.new(|cx| {
                        let mut state = InputState::new(window, cx)
                            .placeholder(zero_label)
                            .default_value(field_text(item, &settings));
                        // The steppers go through `step`, which saves.
                        state.set_step(None, window, cx);
                        state
                    });
                    subscriptions.push(cx.subscribe_in(
                        &state,
                        window,
                        move |view, _, event: &NumberInputEvent, window, cx| {
                            let NumberInputEvent::Step(action) = event;
                            view.step(key, *action, window, cx);
                        },
                    ));
                    subscriptions.push(cx.subscribe_in(
                        &state,
                        window,
                        move |view, _, event: &InputEvent, window, cx| {
                            if is_commit(event) {
                                view.commit_number(key, window, cx);
                            }
                        },
                    ));
                    Field::Number(state)
                }
                Control::Text { placeholder } | Control::Folder { placeholder } => {
                    let state = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(*placeholder)
                            .default_value(field_text(item, &settings))
                    });
                    subscriptions.push(cx.subscribe(&state, move |_, state, event, cx| {
                        if is_commit(event) {
                            let text = state.read(cx).value().to_string();
                            SettingsStore::update(cx, |s| {
                                s.set(key, &Value::String(text));
                            });
                        }
                    }));
                    Field::Text(state)
                }
                Control::Choice(_) | Control::Theme | Control::Font => {
                    let current = field_text(item, &settings);
                    let (choices, selected) = choices_for(item, &current, cx);
                    let searchable = !matches!(item.control, Control::Choice(_));
                    let state = choice_select(choices, &selected, searchable, window, cx);
                    subscriptions.push(cx.subscribe(
                        &state,
                        move |_, _, event: &SelectEvent<SearchableVec<Choice>>, cx| {
                            if let SelectEvent::Confirm(Some(value)) = event {
                                let value = value.clone();
                                SettingsStore::update(cx, |s| {
                                    s.set(key, &Value::String(value));
                                });
                            }
                        },
                    ));
                    Field::Choice(state)
                }
            };
            fields.insert(key, field);
        }
        let themes = load_theme_entries();
        let system_is_light = crate::display_options::system_is_light(cx);
        let last_color_scheme = settings.effective_color_scheme(system_is_light).to_string();
        let last_appearance_mode = settings.appearance_mode.clone();
        let selected_slot = AppearanceSlot::for_system(system_is_light);
        let active_theme = impulse_kit::theme::get_theme(&last_color_scheme);
        let mut view = SettingsView {
            palette,
            focus: cx.focus_handle(),
            category: Category::General,
            search,
            only_modified: false,
            items,
            fields,
            commands: Vec::new(),
            file_types: Vec::new(),
            servers: None,
            installing: false,
            install_message: None,
            themes,
            active_theme,
            last_color_scheme,
            last_appearance_mode,
            selected_slot,
            theme_filter: ThemeFilter::All,
            theme_search,
            hovered_theme: None,
            _subscriptions: subscriptions,
        };
        view.sync(window, cx);
        view
    }

    /// The search field takes the keyboard, as `focusTool` does.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    /// Show one setting (the palette's deep link): search for it.
    pub fn reveal(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| {
            search.set_value(query.to_string(), window, cx);
            search.focus(window, cx);
        });
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_string()
    }

    fn is_searching(&self, cx: &App) -> bool {
        !self.query(cx).is_empty() || self.only_modified
    }

    /// What the right side lists: search results across categories, else
    /// the selected category.
    fn visible_items(&self, cx: &App) -> Vec<&SettingItem> {
        let settings = SettingsStore::get(cx);
        let query = self.query(cx);
        self.items
            .iter()
            .filter(|item| {
                if self.only_modified && !item.is_modified(settings) {
                    return false;
                }
                if !query.is_empty() {
                    return item.matches(&query);
                }
                self.only_modified || item.category == self.category
            })
            .collect()
    }

    fn modified_count(&self, category: Category, cx: &App) -> usize {
        let settings = SettingsStore::get(cx);
        self.items
            .iter()
            .filter(|i| i.category == category && i.is_modified(settings))
            .count()
    }

    // MARK: Keeping the fields current

    /// Show the settings' values in fields that aren't being edited, and
    /// keep the Automation rows in step with their lists.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = SettingsStore::get(cx).clone();
        for item in &self.items {
            let Some(field) = self.fields.get(item.key) else {
                continue;
            };
            let text = field_text(item, &settings);
            match field {
                Field::Number(state) | Field::Text(state) => {
                    set_unless_editing(state, &text, window, cx)
                }
                Field::Choice(state) => {
                    if state.read(cx).selected_value() == Some(&text) {
                        continue;
                    }
                    let (choices, selected) = choices_for(item, &text, cx);
                    state.update(cx, |state, cx| {
                        state.set_items(SearchableVec::new(choices), window, cx);
                        state.set_selected_value(&selected, window, cx);
                    });
                }
            }
        }
        self.sync_commands(&settings.commands_on_save, window, cx);
        self.sync_file_types(&settings.file_type_overrides, window, cx);
        let system_is_light = crate::display_options::system_is_light(cx);
        if settings.appearance_mode != self.last_appearance_mode {
            self.last_appearance_mode = settings.appearance_mode.clone();
            if settings.appearance_mode == "system" {
                self.selected_slot = AppearanceSlot::for_system(system_is_light);
            }
        }
        let effective = settings.effective_color_scheme(system_is_light);
        if effective != self.last_color_scheme {
            self.last_color_scheme = effective.to_string();
            self.active_theme = impulse_kit::theme::get_theme(&self.last_color_scheme);
            if !self.themes.iter().any(|t| t.id == self.active_theme.id) {
                self.themes = load_theme_entries();
            }
        }
    }

    /// Look up a cached theme entry by id or alias without touching disk.
    fn cached_theme(&self, id: &str) -> Option<&ThemeEntry> {
        let normalized = impulse_kit::theme::normalize_theme_id(id);
        self.themes.iter().find(|t| t.id == normalized)
    }

    /// Resolve a theme from the in-memory cache (`self.themes`), falling back
    /// to cached Nord or `self.active_theme` with zero disk I/O during render.
    fn resolve_cached(&self, id: &str) -> &ResolvedTheme {
        self.cached_theme(id)
            .or_else(|| self.cached_theme("nord"))
            .map(|e| &e.resolved)
            .unwrap_or(&self.active_theme)
    }

    /// Reload built-in and user themes from disk, refreshing the cached list,
    /// active theme snapshot, and every theme dropdown's choices.
    fn reload_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.themes = load_theme_entries();
        let system_is_light = crate::display_options::system_is_light(cx);
        self.last_color_scheme = SettingsStore::get(cx)
            .effective_color_scheme(system_is_light)
            .to_string();
        self.active_theme = impulse_kit::theme::get_theme(&self.last_color_scheme);
        self.hovered_theme = None;
        if self.theme_filter == ThemeFilter::Custom && !self.themes.iter().any(|t| t.is_custom) {
            self.theme_filter = ThemeFilter::All;
        }
        for item in &self.items {
            if !matches!(item.control, Control::Theme) {
                continue;
            }
            if let Some(Field::Choice(state)) = self.fields.get(item.key) {
                let current = field_text(item, SettingsStore::get(cx));
                let (choices, selected) = choices_for(item, &current, cx);
                state.update(cx, |state, cx| {
                    state.set_items(SearchableVec::new(choices), window, cx);
                    state.set_selected_value(&selected, window, cx);
                });
            }
        }
        cx.notify();
    }

    /// Create the user themes folder if needed and open it in the file manager.
    fn open_themes_folder(&self, cx: &mut App) {
        if let Some(dir) = impulse_kit::theme::user_themes_dir() {
            let _ = std::fs::create_dir_all(&dir);
            cx.open_with_system(&dir);
        }
    }

    fn sync_commands(
        &mut self,
        commands: &[CommandOnSave],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commands.truncate(commands.len());
        while self.commands.len() < commands.len() {
            let index = self.commands.len();
            let name = text_input("Name", window, cx);
            let pattern = text_input("*.swift", window, cx);
            let line = text_input("command --flag {file}", window, cx);
            let subscriptions = vec![
                commit_on(&name, cx, move |text, s| {
                    if let Some(c) = s.commands_on_save.get_mut(index) {
                        c.name = text;
                    }
                }),
                commit_on(&pattern, cx, move |text, s| {
                    if let Some(c) = s.commands_on_save.get_mut(index) {
                        c.file_pattern = text;
                    }
                }),
                commit_on(&line, cx, move |text, s| {
                    let mut parts = split_command_line(&text).into_iter();
                    if let Some(c) = s.commands_on_save.get_mut(index) {
                        c.command = parts.next().unwrap_or_default();
                        c.args = parts.collect();
                    }
                }),
            ];
            self.commands.push(CommandRow {
                name,
                pattern,
                line,
                _subscriptions: subscriptions,
            });
        }
        for (row, command) in self.commands.iter().zip(commands) {
            let line = join_command_line(
                &std::iter::once(command.command.clone())
                    .chain(command.args.iter().cloned())
                    .collect::<Vec<_>>(),
            );
            set_unless_editing(&row.name, &command.name, window, cx);
            set_unless_editing(&row.pattern, &command.file_pattern, window, cx);
            set_unless_editing(&row.line, &line, window, cx);
        }
    }

    fn sync_file_types(
        &mut self,
        overrides: &[FileTypeOverride],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_types.truncate(overrides.len());
        while self.file_types.len() < overrides.len() {
            let index = self.file_types.len();
            let pattern = text_input("*.py", window, cx);
            let formatter = text_input("formatter (optional)", window, cx);
            let tab_widths = std::iter::once(Choice::new("0", "Tab width: default"))
                .chain(
                    [2, 4, 8]
                        .iter()
                        .map(|w| Choice::new(w.to_string(), format!("Tab width: {w}"))),
                )
                .collect();
            let tab_width = choice_select(tab_widths, "0", false, window, cx);
            let indents = vec![
                Choice::new("default", "Indent: default"),
                Choice::new("spaces", "Spaces"),
                Choice::new("tabs", "Tabs"),
            ];
            let indent = choice_select(indents, "default", false, window, cx);
            let subscriptions = vec![
                commit_on(&pattern, cx, move |text, s| {
                    if let Some(o) = s.file_type_overrides.get_mut(index) {
                        o.pattern = text;
                    }
                }),
                commit_on(&formatter, cx, move |text, s| {
                    let mut parts = split_command_line(&text).into_iter();
                    if let Some(o) = s.file_type_overrides.get_mut(index) {
                        o.format_on_save = parts.next().map(|command| FormatOnSave {
                            command,
                            args: parts.collect(),
                        });
                    }
                }),
                cx.subscribe(
                    &tab_width,
                    move |_, _, event: &SelectEvent<SearchableVec<Choice>>, cx| {
                        if let SelectEvent::Confirm(Some(value)) = event {
                            let width = value.parse::<i64>().unwrap_or(0);
                            SettingsStore::update(cx, |s| {
                                if let Some(o) = s.file_type_overrides.get_mut(index) {
                                    o.tab_width = (width != 0).then_some(width);
                                }
                            });
                        }
                    },
                ),
                cx.subscribe(
                    &indent,
                    move |_, _, event: &SelectEvent<SearchableVec<Choice>>, cx| {
                        if let SelectEvent::Confirm(Some(value)) = event {
                            let spaces = match value.as_str() {
                                "spaces" => Some(true),
                                "tabs" => Some(false),
                                _ => None,
                            };
                            SettingsStore::update(cx, |s| {
                                if let Some(o) = s.file_type_overrides.get_mut(index) {
                                    o.use_spaces = spaces;
                                }
                            });
                        }
                    },
                ),
            ];
            self.file_types.push(FileTypeRow {
                pattern,
                tab_width,
                indent,
                formatter,
                _subscriptions: subscriptions,
            });
        }
        for (row, entry) in self.file_types.iter().zip(overrides) {
            set_unless_editing(&row.pattern, &entry.pattern, window, cx);
            let formatter = entry
                .format_on_save
                .as_ref()
                .map(|f| {
                    join_command_line(
                        &std::iter::once(f.command.clone())
                            .chain(f.args.iter().cloned())
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap_or_default();
            set_unless_editing(&row.formatter, &formatter, window, cx);
            let width = entry.tab_width.unwrap_or(0).to_string();
            let indent = match entry.use_spaces {
                Some(true) => "spaces",
                Some(false) => "tabs",
                None => "default",
            }
            .to_string();
            for (state, value) in [(&row.tab_width, width), (&row.indent, indent)] {
                if state.read(cx).selected_value() != Some(&value) {
                    state.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
                }
            }
        }
    }

    // MARK: Edits

    /// The stepper of a number field.
    fn step(&mut self, key: &str, action: StepAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(control) = self
            .items
            .iter()
            .find(|i| i.key == key)
            .map(|i| i.control.clone())
        else {
            return;
        };
        let up = action == StepAction::Increment;
        SettingsStore::update(cx, |s| match control {
            Control::Integer { min, max, step, .. } => {
                let value = s.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
                let value = if up { value + step } else { value - step };
                s.set(key, &json!(value.clamp(min, max)));
            }
            Control::Decimal { min, max, step } => {
                let value = s.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let value = if up { value + step } else { value - step };
                let value = (value.clamp(min, max) * 100.0).round() / 100.0;
                s.set(key, &json!(value));
            }
            _ => {}
        });
        self.show_value(key, window, cx);
    }

    /// Put the setting's value in its number field, even while it has the
    /// keyboard (stepping focuses it; a commit may have clamped the value).
    fn show_value(&self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(item), Some(Field::Number(state))) = (
            self.items.iter().find(|i| i.key == key),
            self.fields.get(key),
        ) else {
            return;
        };
        let text = field_text(item, SettingsStore::get(cx));
        if state.read(cx).value() != text {
            state.update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    /// Typed into a number field: on Return or when focus leaves, the value
    /// (clamped to its range); empty is 0 when 0 has a label.
    fn commit_number(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter().find(|i| i.key == key).cloned() else {
            return;
        };
        let Some(Field::Number(state)) = self.fields.get(key) else {
            return;
        };
        let text = state.read(cx).value().to_string();
        let settings = SettingsStore::get(cx).clone();
        let value = match item.control {
            Control::Integer {
                min,
                max,
                zero_label,
                ..
            } => {
                let current = settings.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                let parsed = if digits.is_empty() {
                    if zero_label.is_some() {
                        0
                    } else {
                        current
                    }
                } else {
                    digits.parse().unwrap_or(current)
                };
                json!(parsed.clamp(min, max))
            }
            _ => return,
        };
        if settings.get(key) != Some(value.clone()) {
            SettingsStore::update(cx, |s| {
                s.set(key, &value);
            });
        }
        // Unchanged, clamped or not a number: show the value as saved.
        self.show_value(key, window, cx);
    }

    /// Choose a folder in an open panel; stored with `~`.
    fn choose_folder(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    let value = abbreviate_home(&path.to_string_lossy());
                    cx.update(|cx| {
                        SettingsStore::update(cx, |s| {
                            s.set(key, &Value::String(value));
                        })
                    });
                }
            }
        })
        .detach();
    }

    /// Run a workbench command from here (Open settings.json, Keyboard
    /// Shortcuts): it goes up from this tab to the workbench.
    fn run(&self, id: &str, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
        window.dispatch_action(Box::new(RunCommand::new(id)), cx);
    }

    pub(crate) fn select_category(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.only_modified = false;
        self.hovered_theme = None;
        self.category = category;
        if category == Category::LanguageServers {
            self.reload_servers(cx);
        }
        cx.notify();
    }

    fn reload_servers(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async {
            Servers {
                managed: impulse_lsp::managed::managed_status(),
                system: impulse_lsp::managed::system_status(),
                npm: impulse_lsp::managed::npm_is_available(),
            }
        });
        cx.spawn(async move |view, cx| {
            let servers = task.await;
            let _ = view.update(cx, |view, cx| {
                view.servers = Some(servers);
                cx.notify();
            });
        })
        .detach();
    }

    fn install_servers(&mut self, cx: &mut Context<Self>) {
        self.installing = true;
        self.install_message = None;
        cx.notify();
        let task = cx.background_spawn(async { impulse_lsp::managed::install() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.installing = false;
                view.install_message = Some(match result {
                    Ok(_) => ("Language servers installed.".into(), false),
                    Err(message) => (message, true),
                });
                view.reload_servers(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // MARK: Drawing

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let searching = self.is_searching(cx);
        let has_query = !self.search.read(cx).value().is_empty();
        let mut categories = div().flex().flex_col().gap(px(2.));
        for (index, category) in Category::ALL.into_iter().enumerate() {
            let selected = !searching && self.category == category;
            let modified = self.modified_count(category, cx);
            categories = categories.child(
                div()
                    .id(("category", index))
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
                        view.select_category(category, window, cx)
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
                    .when(modified > 0, |d| {
                        d.child(
                            div()
                                .id(("modified-count", index))
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(hsla(p.accent))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!("{modified} changed from the default"))
                                        .build(window, cx)
                                })
                                .child(modified.to_string()),
                        )
                    }),
            );
        }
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
                    .gap(px(2.))
                    .h(px(28.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .mb(px(8.))
                    .rounded(px(metrics::RADIUS))
                    .bg(hsla(p.raised))
                    // The focus ring, as `chrome_text_field` draws it.
                    .border_1()
                    .border_color(hsla(
                        if self.search.read(cx).focus_handle(cx).is_focused(window) {
                            p.focus_ring
                        } else {
                            p.hairline
                        },
                    ))
                    .child(icon("search", 12., p.text_tertiary))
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
                                .id("clear-settings-search")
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
                    .id("settings-categories")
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
                    .gap(px(4.))
                    .pt(px(6.))
                    .child(
                        ChromeCheckbox::new("only-modified")
                            .checked(self.only_modified)
                            .label("Only changed settings")
                            .small()
                            .label_style(11.5, self.palette.text_secondary)
                            .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                view.only_modified = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("open-settings-json")
                            .role(gpui_kit::Role::Button)
                            .aria_label("Open settings.json")
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(6.))
                            .py(px(4.))
                            .mx(px(-6.))
                            .rounded(px(metrics::RADIUS_SMALL))
                            .text_size(px(11.5))
                            .text_color(hsla(p.accent))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.run("open_settings_json", window, cx)
                            }))
                            .child(icon("file-code", 11., p.accent))
                            .child("Open settings.json"),
                    ),
            )
    }

    fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let searching = self.is_searching(cx);
        let page = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(820.))
            .mx_auto()
            .px(px(28.))
            .py(px(22.));
        let body = if !searching && self.category == Category::Advanced {
            self.advanced(page, cx)
        } else if !searching && self.category == Category::Automation {
            self.automation(page.max_w(px(900.)), cx)
        } else if !searching && self.category == Category::LanguageServers {
            self.language_servers(page, cx)
        } else if !searching && self.category == Category::Appearance {
            self.appearance(page.max_w(px(860.)), window, cx)
        } else {
            self.settings_list(page, window, cx)
        };
        div()
            .id("settings-content")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scrollbar()
            .bg(hsla(p.content))
            .child(body)
            .into_any_element()
    }

    fn page_title(&self, title: impl Into<SharedString>) -> impl IntoElement {
        div()
            .text_size(px(18.))
            // SF Pro's line at 18 points.
            .line_height(px(21.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(self.palette.text))
            .child(title.into())
    }

    fn section_title(&self, title: String) -> gpui_kit::Div {
        div()
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(self.palette.text_tertiary))
            .child(crate::workbench_chrome::tracked(&title.to_uppercase()))
    }

    fn settings_list(
        &self,
        mut page: gpui_kit::Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let p = &self.palette;
        let searching = self.is_searching(cx);
        let items = self.visible_items(cx);
        page = page.child(div().pb(px(10.)).child(self.page_title(if searching {
            "Results".to_string()
        } else {
            self.category.title().to_string()
        })));
        if items.is_empty() {
            page = page.child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(p.text_secondary))
                    .child(if self.only_modified {
                        "Everything is at its default.".to_string()
                    } else {
                        format!("No settings match \u{201c}{}\u{201d}.", self.query(cx))
                    }),
            );
        }
        // Items grouped by section (with the category in search results).
        let mut last_section = String::new();
        for item in items {
            let section = if searching {
                format!("{} \u{203a} {}", item.category.title(), item.section)
            } else {
                item.section.to_string()
            };
            if section != last_section {
                page = page.child(self.section_title(section.clone()).pt(px(14.)).pb(px(4.)));
                last_section = section;
            }
            page = page
                .child(self.setting_row(item, window, cx))
                .child(div().h(px(1.)).bg(hsla(p.hairline)));
        }
        page
    }

    /// One setting: title, key and description, its control, and a reset
    /// when it differs from the default.
    fn setting_row(
        &self,
        item: &SettingItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let modified = item.is_modified(SettingsStore::get(cx));
        let key = item.key;
        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(9.))
            .pl(px(14.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(9.))
                    .bottom(px(9.))
                    .w(px(2.))
                    .when(modified, |d| d.bg(hsla(p.accent))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.text))
                                    .child(item.title),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(item.key),
                            ),
                    )
                    .children(item.detail.map(|detail| {
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(detail)
                    })),
            )
            .child(div().flex_none().child(self.control(item, window, cx)))
            .child(if modified {
                icon_button(named("reset", key), "rotate-ccw", "Reset to default", p)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(item) = view.items.iter().find(|i| i.key == key) {
                            let item = item.clone();
                            SettingsStore::update(cx, |s| item.reset(s));
                        }
                    }))
                    .into_any_element()
            } else {
                div().size(px(22.)).flex_none().into_any_element()
            })
    }

    /// Up and down arrows, one above the other (`NSStepper`).
    /// Swift's `Stepper`: an 18x24 pill, the halves split by a hairline,
    /// with chevrons 8 wide.
    fn stepper(&self, key: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let fill = p.raised;
        let line = p.hairline;
        let chevron = p.text_secondary;
        let half = |id: &'static str, name: &'static str, action: StepAction| {
            div()
                .id(named(id, key))
                .h(px(11.))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(hsla(p.hover)))
                .on_click(
                    cx.listener(move |view, _, window, cx| view.step(key, action, window, cx)),
                )
                .child(icon(name, 16., chevron))
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(18.))
            .h(px(24.))
            .rounded(px(6.))
            .bg(hsla(fill))
            .border_1()
            .border_color(hsla(p.hairline))
            .overflow_hidden()
            .child(half("step-up", "chevron-up", StepAction::Increment))
            .child(div().mx(px(2.)).h(px(1.)).flex_none().bg(hsla(line)))
            .child(half("step-down", "chevron-down", StepAction::Decrement))
            .into_any_element()
    }

    /// An on/off switch the size and colors of Swift's small `NSSwitch`:
    /// a 44×20 track and a pill knob, the accent when on.
    fn switch(&self, key: &'static str, on: bool) -> AnyElement {
        let p = &self.palette;
        let track = if on {
            p.accent
        } else {
            p.raised.mix(p.text, if p.is_light { 0.08 } else { 0.12 })
        };
        let border = if on { p.accent } else { p.hairline_strong };
        let knob = if on {
            p.text_on_accent
        } else if p.is_light {
            p.overlay
        } else {
            p.text_secondary.mix(p.text, 0.55)
        };
        div()
            .id(named("switch", key))
            .flex_none()
            .w(px(44.))
            .h(px(20.))
            .p(px(2.))
            .flex()
            .when(on, |d| d.justify_end())
            .rounded_full()
            .bg(hsla(track))
            .border_1()
            .border_color(hsla(border))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                SettingsStore::update(cx, |s| {
                    s.set(key, &json!(!on));
                })
            })
            .child(
                div()
                    .w(px(26.))
                    .h_full()
                    .rounded_full()
                    .bg(hsla(knob))
                    .shadow_xs(),
            )
            .into_any_element()
    }

    fn control(
        &self,
        item: &SettingItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = item.key;
        let field = self.fields.get(key);
        match (&item.control, field) {
            (Control::Toggle, _) => {
                let on = SettingsStore::get(cx)
                    .get(key)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.switch(key, on)
            }
            // The value as text and a stepper, as Swift's decimal control.
            (Control::Decimal { .. }, _) => {
                let value = SettingsStore::get(cx)
                    .get(key)
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .w(px(40.))
                            .flex()
                            .justify_end()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(format!("{value:.1}")),
                    )
                    .child(self.stepper(key, cx))
                    .into_any_element()
            }
            // A field and an up/down stepper beside it, as Swift's
            // TextField and Stepper.
            (Control::Integer { .. }, Some(Field::Number(state))) => {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    // A rounded-border NSTextField: the text field color,
                    // digits on the right in the mono font.
                    .child(
                        div()
                            .w(px(84.))
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .px(px(6.))
                            .rounded(px(metrics::RADIUS))
                            .border_1()
                            .border_color(hsla(
                                if state.read(cx).focus_handle(cx).is_focused(window) {
                                    self.palette.focus_ring
                                } else {
                                    self.palette.hairline_strong
                                },
                            ))
                            .bg(hsla(self.palette.panel))
                            .child(
                                Input::new(state)
                                    .small()
                                    .appearance(false)
                                    .px_0()
                                    .text_right()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.)),
                            ),
                    )
                    .child(self.stepper(key, cx))
                    .into_any_element()
            }
            (Control::Text { .. }, Some(Field::Text(state))) => {
                text_field(state).w(px(210.)).into_any_element()
            }
            (Control::Folder { .. }, Some(Field::Text(state))) => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(text_field(state).w(px(150.)))
                .child(
                    Button::new(named("choose", key))
                        .label("Choose\u{2026}")
                        .small()
                        .on_click(cx.listener(move |view, _, _, cx| view.choose_folder(key, cx))),
                )
                .into_any_element(),
            // A pop-up button as wide as its title, centered where Swift's
            // 210-wide Picker frame is. When `color_scheme` appears in search
            // results, also show a miniature swatch chip and a link to the
            // full Appearance theme gallery.
            (control, Some(Field::Choice(state))) => {
                let p = &self.palette;
                let current = SettingsStore::get(cx)
                    .get(key)
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let title = if matches!(control, Control::Theme) {
                    self.cached_theme(&current)
                        .map(|e| e.resolved.name.clone())
                        .unwrap_or_else(|| current.clone())
                } else {
                    choice_title(item, &current)
                };
                let run = gpui_kit::TextRun {
                    len: title.len(),
                    font: gpui_kit::font(crate::workbench::UI_FONT),
                    color: hsla(p.text),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let width = window
                    .text_system()
                    .shape_line(title.into(), px(13.), &[run], None)
                    .width;
                if matches!(control, Control::Theme) {
                    let resolved = self.resolve_cached(&current);
                    return div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(swatch_chip(resolved))
                        .child(
                            popup_frame(p).w(width + px(40.)).max_w(px(180.)).child(
                                popup(state)
                                    .menu_width(px(240.))
                                    .accessibility_label(item.title),
                            ),
                        )
                        .child(
                            chrome_button(
                                named("browse-themes-from-search", key),
                                "Browse\u{2026}",
                                Some("palette"),
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    view.select_category(Category::Appearance, window, cx)
                                },
                            )),
                        )
                        .into_any_element();
                }
                // NSPopUpButton's 24-point frame around its 22-point face.
                div()
                    .w(px(210.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        popup_frame(p).w(width + px(40.)).max_w(px(210.)).child(
                            popup(state)
                                .menu_width(px(240.))
                                .accessibility_label(item.title),
                        ),
                    )
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// Appearance page: appearance mode selector, live syntax-highlighted
    /// specimen preview card, ANSI terminal & diff strip, filterable swatch
    /// pill grid, and user-theme tools.
    fn appearance(
        &self,
        mut page: gpui_kit::Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let p = &self.palette;
        let settings = SettingsStore::get(cx).clone();
        let defaults = Settings::default();
        let system_is_light = crate::display_options::system_is_light(cx);
        let is_system_mode = settings.appearance_mode == "system";
        let is_modified = settings.appearance_mode != defaults.appearance_mode
            || settings.color_scheme != defaults.color_scheme
            || settings.dark_color_scheme != defaults.dark_color_scheme
            || settings.light_color_scheme != defaults.light_color_scheme;

        let target_setting = if is_system_mode {
            match self.selected_slot {
                AppearanceSlot::Dark => settings.dark_color_scheme.as_str(),
                AppearanceSlot::Light => settings.light_color_scheme.as_str(),
            }
        } else {
            settings.color_scheme.as_str()
        };
        let target_entry = self.cached_theme(target_setting);
        let target_resolved = self.resolve_cached(target_setting);
        let target_id = target_resolved.id.as_str();

        let hovered_entry = self
            .hovered_theme
            .as_deref()
            .and_then(|id| self.themes.iter().find(|t| t.id == id));
        let is_hover_preview = hovered_entry.is_some_and(|h| h.id != target_id);

        let (specimen_theme, specimen_custom) = match hovered_entry.or(target_entry) {
            Some(entry) => (&entry.resolved, entry.is_custom),
            None => (target_resolved, false),
        };

        let has_custom = self.themes.iter().any(|t| t.is_custom);
        let query = self.theme_search.read(cx).value().to_string();
        let filtered = filter_themes(&self.themes, self.theme_filter, &query);
        let folder_tip = impulse_kit::theme::user_themes_dir()
            .map(|d| format!("Open {}", abbreviate_home(&d.to_string_lossy())))
            .unwrap_or_else(|| "Open user themes folder".into());

        // Page header + folder/reload actions.
        page = page.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pb(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .min_w_0()
                        .child(self.page_title("Appearance"))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_secondary))
                                .child("Colors for the window, editor, and terminal."),
                        ),
                )
                .when(is_modified, |d| {
                    d.child(
                        icon_button(
                            "reset-theme",
                            "rotate-ccw",
                            "Reset appearance settings to defaults",
                            p,
                        )
                        .on_click(move |_, _, cx| {
                            let d = Settings::default();
                            SettingsStore::update(cx, |s| {
                                s.appearance_mode = d.appearance_mode;
                                s.color_scheme = d.color_scheme;
                                s.dark_color_scheme = d.dark_color_scheme;
                                s.light_color_scheme = d.light_color_scheme;
                            });
                        }),
                    )
                })
                .child(
                    div()
                        .id("open-themes-folder-wrap")
                        .tooltip(move |window, cx| {
                            Tooltip::new(folder_tip.clone()).build(window, cx)
                        })
                        .child(
                            chrome_button(
                                "open-themes-folder",
                                "Open Themes Folder",
                                Some("folder-open"),
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.open_themes_folder(cx))),
                        ),
                )
                .child(
                    div()
                        .id("reload-themes-wrap")
                        .tooltip(|window, cx| {
                            Tooltip::new("Reload themes from the user themes folder")
                                .build(window, cx)
                        })
                        .child(
                            chrome_button(
                                "reload-themes",
                                "Reload Themes",
                                Some("refresh-cw"),
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(|_, _, cx| {
                                crate::theme_watch::bump(cx);
                            }),
                        ),
                ),
        );

        // Appearance mode control (Manual | Follow System) + target slot cards.
        let mode_group = segmented(p)
            .child(
                segment("appearance-mode-manual", "Manual", !is_system_mode, p)
                    .cursor_pointer()
                    .role(gpui_kit::Role::Button)
                    .aria_label("Manual appearance mode")
                    .aria_selected(!is_system_mode)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.hovered_theme = None;
                        SettingsStore::update(cx, |s| s.appearance_mode = "manual".into());
                    })),
            )
            .child(
                segment("appearance-mode-system", "Follow System", is_system_mode, p)
                    .cursor_pointer()
                    .role(gpui_kit::Role::Button)
                    .aria_label("Follow System appearance mode")
                    .aria_selected(is_system_mode)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.hovered_theme = None;
                        view.selected_slot =
                            AppearanceSlot::for_system(crate::display_options::system_is_light(cx));
                        SettingsStore::update(cx, |s| s.appearance_mode = "system".into());
                    })),
            );

        let system_indicator = if system_is_light {
            "System: Light"
        } else {
            "System: Dark"
        };

        let mut mode_section = div().flex().flex_col().gap(px(10.)).pb(px(14.)).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.text_secondary))
                        .child("Appearance Mode"),
                )
                .child(mode_group)
                .when(is_system_mode, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(22.))
                            .px(px(8.))
                            .rounded_full()
                            .border_1()
                            .border_color(hsla(p.hairline_strong))
                            .bg(hsla(p.raised))
                            .text_size(px(11.))
                            .text_color(hsla(p.text_secondary))
                            .child(system_indicator),
                    )
                }),
        );

        if is_system_mode {
            let dark_theme = self.resolve_cached(&settings.dark_color_scheme);
            let light_theme = self.resolve_cached(&settings.light_color_scheme);
            let slot_card = |id: &'static str,
                             label: &'static str,
                             slot: AppearanceSlot,
                             resolved: &ResolvedTheme,
                             is_os_active: bool| {
                let selected = self.selected_slot == slot;
                let aria = if is_os_active {
                    format!("{label}: {} (currently active)", resolved.name)
                } else {
                    format!("{label}: {}", resolved.name)
                };
                div()
                    .id(id)
                    .relative()
                    .role(gpui_kit::Role::Button)
                    .aria_label(aria)
                    .aria_selected(selected)
                    .flex()
                    .flex_1()
                    .min_w(px(180.))
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.border_color(hsla(p.accent))
                            .bg(hsla(p.selection))
                            .child(selection_ring(Some(10.), p.accent.opacity(0.18)))
                    })
                    .when(!selected, |d| {
                        d.border_color(hsla(p.hairline_strong))
                            .bg(hsla(p.raised))
                            .hover(|s| s.border_color(hsla(p.text_tertiary)).bg(hsla(p.hover)))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.selected_slot = slot;
                        view.hovered_theme = None;
                        cx.notify();
                    }))
                    .child(swatch_chip(resolved))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(p.text_secondary))
                                            .child(label),
                                    )
                                    .when(is_os_active, |d| {
                                        d.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(hsla(p.accent.opacity(0.18)))
                                                .text_size(px(9.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(hsla(p.accent))
                                                .child("Active"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(hsla(p.text))
                                    .truncate()
                                    .child(resolved.name.clone()),
                            ),
                    )
            };

            mode_section = mode_section.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(slot_card(
                        "appearance-slot-dark",
                        "Dark Theme",
                        AppearanceSlot::Dark,
                        dark_theme,
                        !system_is_light,
                    ))
                    .child(slot_card(
                        "appearance-slot-light",
                        "Light Theme",
                        AppearanceSlot::Light,
                        light_theme,
                        system_is_light,
                    )),
            );
        }

        page = page.child(mode_section);

        // Top live syntax specimen preview card.
        page = page.child(self.specimen_card(specimen_theme, specimen_custom, is_hover_preview));

        // Filter bar: All / Dark / Light [/ Custom] + filter input + count.
        let mut segments = vec![ThemeFilter::All, ThemeFilter::Dark, ThemeFilter::Light];
        if has_custom {
            segments.push(ThemeFilter::Custom);
        }
        let mut filter_group = segmented(p);
        for (index, kind) in segments.into_iter().enumerate() {
            let selected = self.theme_filter == kind;
            filter_group = filter_group.child(
                segment(("theme-filter", index), kind.label(), selected, p)
                    .cursor_pointer()
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("Show {} themes", kind.label().to_lowercase()))
                    .aria_selected(selected)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.theme_filter = kind;
                        view.hovered_theme = None;
                        cx.notify();
                    })),
            );
        }

        let total = self.themes.len();
        let shown = filtered.len();
        let count_label = if shown == total {
            format!("{total} themes")
        } else {
            format!("{shown} of {total} themes")
        };

        page = page.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .pt(px(18.))
                .pb(px(12.))
                .child(filter_group)
                .child(chrome_text_field(&self.theme_search, "search", p, window, cx).w(px(210.)))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(count_label),
                ),
        );

        // Swatch pill grid.
        if filtered.is_empty() {
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(14.))
                    .text_size(px(12.5))
                    .text_color(hsla(p.text_secondary))
                    .child("No themes match your filter.")
                    .child(
                        div()
                            .id("clear-theme-filters")
                            .text_size(px(12.))
                            .text_color(hsla(p.accent))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.theme_filter = ThemeFilter::All;
                                view.hovered_theme = None;
                                view.theme_search
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                cx.notify();
                            }))
                            .child("Clear filters"),
                    ),
            );
        } else {
            let mut grid = div().id("theme-swatches").flex().flex_wrap().gap(px(8.));
            for entry in filtered {
                let id = entry.id.clone();
                let pill_id: SharedString = format!("theme-pill-{}", entry.id).into();
                let hover_id = id.clone();
                let click_id = id.clone();
                let click_is_light = entry.resolved.is_light;
                let active = entry.id == target_id;
                let variant = if entry.resolved.is_light {
                    "light"
                } else {
                    "dark"
                };
                let aria = if active {
                    format!("{} ({variant} theme), active", entry.resolved.name)
                } else {
                    format!("{} ({variant} theme)", entry.resolved.name)
                };
                let pill = div()
                    .id(pill_id)
                    .relative()
                    .role(gpui_kit::Role::Button)
                    .aria_label(aria)
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(32.))
                    .pl(px(7.))
                    .pr(px(12.))
                    .rounded_full()
                    .border_1()
                    .cursor_pointer()
                    .when(active, |d| {
                        d.border_color(hsla(p.accent))
                            .bg(hsla(p.selection))
                            .child(selection_ring(None, p.accent.opacity(0.20)))
                    })
                    .when(!active, |d| {
                        d.border_color(hsla(p.hairline_strong))
                            .bg(hsla(p.raised))
                            .hover(|s| s.border_color(hsla(p.text_tertiary)).bg(hsla(p.hover)))
                    })
                    .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                        if *hovered {
                            if view.hovered_theme.as_deref() != Some(hover_id.as_str()) {
                                view.hovered_theme = Some(hover_id.clone());
                                cx.notify();
                            }
                        } else if view.hovered_theme.as_deref() == Some(hover_id.as_str()) {
                            view.hovered_theme = None;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.hovered_theme = None;
                        let chosen = click_id.clone();
                        let slot = view.selected_slot;
                        SettingsStore::update(cx, |s| {
                            assign_studio_theme(s, slot, chosen, click_is_light);
                        });
                    }))
                    .child(swatch_chip(&entry.resolved))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(hsla(if active { p.text } else { p.text_secondary }))
                            .whitespace_nowrap()
                            .child(entry.resolved.name.clone()),
                    )
                    .when(entry.is_custom, |d| {
                        d.child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(9.5))
                                .text_color(hsla(p.text_tertiary))
                                .child("custom"),
                        )
                    });
                grid = grid.child(pill);
            }
            page = page.child(grid);
        }

        // Render any other catalog settings in Appearance (excluding the keys
        // represented by the Appearance Studio above).
        let extra: Vec<&SettingItem> = self
            .items
            .iter()
            .filter(|i| {
                i.category == Category::Appearance
                    && !matches!(
                        i.key,
                        "color_scheme"
                            | "appearance_mode"
                            | "dark_color_scheme"
                            | "light_color_scheme"
                    )
            })
            .collect();
        if !extra.is_empty() {
            let mut last_section = String::new();
            for item in extra {
                if item.section != last_section {
                    page = page.child(
                        self.section_title(item.section.to_string())
                            .pt(px(20.))
                            .pb(px(4.)),
                    );
                    last_section = item.section.to_string();
                }
                page = page
                    .child(self.setting_row(item, window, cx))
                    .child(div().h(px(1.)).bg(hsla(p.hairline)));
            }
        }
        page
    }

    /// Homepage-inspired specimen preview card for `theme`.
    fn specimen_card(
        &self,
        theme: &ResolvedTheme,
        is_custom: bool,
        is_hover_preview: bool,
    ) -> impl IntoElement {
        let bg = Rgba::from_hex(&theme.bg);
        let surface = Rgba::from_hex(&theme.bg_surface);
        let term_bg = Rgba::from_hex(&theme.terminal_bg);
        let fg = Rgba::from_hex(&theme.fg);
        let fg_comment = Rgba::from_hex(&theme.fg_comment);
        let accent = Rgba::from_hex(&theme.accent);
        let magenta = Rgba::from_hex(&theme.magenta);
        let term_fg = Rgba::from_hex(&theme.terminal_fg);
        let git_added = Rgba::from_hex(&theme.git_added);
        let git_deleted = Rgba::from_hex(&theme.git_deleted);
        let git_modified = Rgba::from_hex(&theme.git_modified);

        let variant = if theme.is_light { "light" } else { "dark" };
        let header_dots = [
            Rgba::from_hex(&theme.red),
            Rgba::from_hex(&theme.orange),
            Rgba::from_hex(&theme.yellow),
            Rgba::from_hex(&theme.green),
            accent,
            Rgba::from_hex(&theme.blue),
            magenta,
        ];
        let (code, runs) = build_specimen_runs(theme);

        const ANSI_NAMES: [&str; 16] = [
            "Black",
            "Red",
            "Green",
            "Yellow",
            "Blue",
            "Magenta",
            "Cyan",
            "White",
            "Bright Black",
            "Bright Red",
            "Bright Green",
            "Bright Yellow",
            "Bright Blue",
            "Bright Magenta",
            "Bright Cyan",
            "Bright White",
        ];

        let ansi_group = |start: usize, end: usize| {
            let mut row = div().flex().items_center().gap(px(3.));
            for (index, name) in ANSI_NAMES.iter().enumerate().take(end).skip(start) {
                let hex = theme.terminal_palette[index].clone();
                let color = Rgba::from_hex(&hex);
                let label = format!("ANSI {index} \u{00b7} {name} ({hex})");
                row = row.child(
                    div()
                        .id(("ansi-swatch", index))
                        .w(px(11.))
                        .h(px(14.))
                        .rounded(px(3.))
                        .bg(hsla(color))
                        .border_1()
                        .border_color(hsla(fg.opacity(0.18)))
                        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)),
                );
            }
            row
        };

        // GPUI's `overflow_hidden()` clips to a plain rectangle rather than a
        // rounded one, so the top and bottom strips round their own outer
        // corners to `outer_radius - border_width` (12 - 1 = 11px) to sit flush
        // inside the card's 1px border without square corners bleeding over it.
        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .border_1()
            .border_color(hsla(fg.opacity(0.16)))
            .bg(hsla(bg))
            // Header bar: name, dark/light (+ custom) badges, 7 palette dots.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(10.))
                    .rounded_t(px(11.))
                    .bg(hsla(surface))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(fg))
                            .child(theme.name.clone()),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(hsla(accent.opacity(0.16)))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(accent))
                            .child(variant),
                    )
                    .when(is_custom, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(hsla(magenta.opacity(0.16)))
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(magenta))
                                .child("custom"),
                        )
                    })
                    .when(is_hover_preview, |d| {
                        d.child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(hsla(fg_comment))
                                .child("preview"),
                        )
                    })
                    .child(div().flex_1())
                    .child(div().flex().items_center().gap(px(6.)).children(
                        header_dots.into_iter().map(|dot| {
                            div()
                                .size(px(10.))
                                .rounded_full()
                                .bg(hsla(dot))
                                .border_1()
                                .border_color(hsla(fg.opacity(0.20)))
                        }),
                    )),
            )
            .child(div().h(px(1.)).bg(hsla(fg.opacity(0.10))))
            // Syntax-highlighted Rust code snippet body.
            .child(
                div()
                    .px(px(18.))
                    .py(px(15.))
                    .bg(hsla(bg))
                    .font_family(MONO_FONT)
                    .text_size(px(13.))
                    .line_height(px(21.5))
                    .text_color(hsla(fg))
                    .child(StyledText::new(code).with_runs(runs)),
            )
            .child(div().h(px(1.)).bg(hsla(fg.opacity(0.10))))
            // Compact terminal prompt + diff stat + 16 ANSI color swatches strip.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(9.))
                    .rounded_b(px(11.))
                    .bg(hsla(term_bg))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .child(div().text_color(hsla(accent)).child("$"))
                            .child(div().text_color(hsla(term_fg)).child("git status"))
                            .child(div().text_color(hsla(fg_comment)).child("\u{00b7}"))
                            .child(div().text_color(hsla(git_added)).child("+18"))
                            .child(div().text_color(hsla(git_deleted)).child("\u{2212}4"))
                            .child(div().text_color(hsla(git_modified)).child("~2")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(ansi_group(0, 8))
                            .child(ansi_group(8, 16)),
                    ),
            )
    }

    /// Settings edited elsewhere: keyboard shortcuts and settings.json.
    fn advanced(&self, page: gpui_kit::Div, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = &self.palette;
        let link = |id: &'static str,
                    title: &'static str,
                    detail: &'static str,
                    name: &'static str,
                    command: &'static str,
                    cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(hsla(p.hairline))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, window, cx| view.run(command, window, cx)))
                .child(
                    div()
                        .w(px(22.))
                        .flex()
                        .justify_center()
                        .child(icon(name, 15., p.accent)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_secondary))
                                .child(detail),
                        ),
                )
                .child(icon("chevron-right", 12., p.text_tertiary))
        };
        page.child(div().pb(px(14.)).child(self.page_title("Advanced")))
            .child(link(
                "advanced-keybindings",
                "Keyboard shortcuts",
                "Rebind any command, and add shortcuts that run shell commands.",
                "keyboard",
                "open_keybindings",
                cx,
            ))
            .child(link(
                "advanced-settings-json",
                "settings.json",
                "Every setting as JSON, with completion and validation in the editor.",
                "file-code",
                "open_settings_json",
                cx,
            ))
    }

    fn list_header(
        &self,
        id: &'static str,
        title: &str,
        detail: &str,
        add: impl Fn(&mut Settings) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pt(px(18.))
            .pb(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(self.section_title(title.to_string()).flex_1())
                    .child(add_button(id, p).on_click(cx.listener(move |_, _, _, cx| {
                        SettingsStore::update(cx, |s| add(s));
                    }))),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(detail.to_string()),
            )
    }

    fn empty_note(&self, text: &'static str) -> impl IntoElement {
        div()
            .py(px(6.))
            .text_size(px(12.))
            .text_color(hsla(self.palette.text_tertiary))
            .child(text)
    }

    /// Commands on save and per-file-type overrides.
    fn automation(&self, mut page: gpui_kit::Div, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = self.palette.clone();
        let settings = SettingsStore::get(cx).clone();
        page = page
            .child(div().pb(px(4.)).child(self.page_title("Automation")))
            .child(self.list_header(
                "add-command",
                "Commands on save",
                "Run after saving files that match a pattern, e.g. a linter or code generator.",
                |s| {
                    s.commands_on_save.push(CommandOnSave {
                        name: "New command".into(),
                        ..Default::default()
                    })
                },
                cx,
            ));
        if settings.commands_on_save.is_empty() {
            page = page.child(self.empty_note("No commands yet."));
        }
        for (index, (row, entry)) in self
            .commands
            .iter()
            .zip(&settings.commands_on_save)
            .enumerate()
        {
            let reload = entry.reload_file;
            page = page
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(6.))
                        .child(mono_field(&row.name).w(px(130.)).flex_none())
                        .child(mono_field(&row.pattern).w(px(110.)).flex_none())
                        .child(mono_field(&row.line).flex_1().min_w_0())
                        .child(
                            div()
                                .id(("reload", index))
                                .tooltip(|window, cx| {
                                    Tooltip::new(
                                        "Reload the file afterwards (for commands that rewrite it)",
                                    )
                                    .build(window, cx)
                                })
                                .child(
                                    ChromeCheckbox::new(("reload-check", index))
                                        .checked(reload)
                                        .label("Reload")
                                        .label_style(11.5, p.text_secondary)
                                        .on_click(move |checked, _, cx| {
                                            let checked = *checked;
                                            SettingsStore::update(cx, |s| {
                                                if let Some(c) = s.commands_on_save.get_mut(index) {
                                                    c.reload_file = checked;
                                                }
                                            })
                                        }),
                                ),
                        )
                        .child(
                            icon_button(("remove-command", index), "trash-2", "Remove", &p)
                                .on_click(move |_, _, cx| {
                                    SettingsStore::update(cx, |s| {
                                        if index < s.commands_on_save.len() {
                                            s.commands_on_save.remove(index);
                                        }
                                    })
                                }),
                        ),
                )
                .child(div().h(px(1.)).bg(hsla(p.hairline)));
        }
        page = page.child(self.list_header(
            "add-file-type",
            "File types",
            "Indentation and a formatter per file pattern, overriding the editor defaults.",
            |s| {
                s.file_type_overrides.push(FileTypeOverride {
                    pattern: "*.ext".into(),
                    ..Default::default()
                })
            },
            cx,
        ));
        if settings.file_type_overrides.is_empty() {
            page = page.child(self.empty_note("No overrides yet."));
        }
        for (index, row) in self
            .file_types
            .iter()
            .take(settings.file_type_overrides.len())
            .enumerate()
        {
            page = page
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(6.))
                        .child(mono_field(&row.pattern).w(px(110.)).flex_none())
                        .child(
                            popup_frame(&p)
                                .w(px(150.))
                                .flex_none()
                                .child(popup(&row.tab_width)),
                        )
                        .child(
                            popup_frame(&p)
                                .w(px(130.))
                                .flex_none()
                                .child(popup(&row.indent)),
                        )
                        .child(mono_field(&row.formatter).flex_1().min_w_0())
                        .child(
                            icon_button(("remove-file-type", index), "trash-2", "Remove", &p)
                                .on_click(move |_, _, cx| {
                                    SettingsStore::update(cx, |s| {
                                        if index < s.file_type_overrides.len() {
                                            s.file_type_overrides.remove(index);
                                        }
                                    })
                                }),
                        ),
                )
                .child(div().h(px(1.)).bg(hsla(p.hairline)));
        }
        page
    }

    fn server_row(&self, status: &ServerStatus) -> impl IntoElement {
        let p = &self.palette;
        let installed = status.installed();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(7.))
                    .child(icon(
                        if installed { "circle-check" } else { "circle" },
                        13.,
                        if installed {
                            p.success
                        } else {
                            p.text_tertiary
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .text_color(hsla(p.text))
                            .child(status.command.clone()),
                    )
                    .child(
                        div()
                            .max_w(px(360.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(match &status.resolved_path {
                                Some(path) => abbreviate_home(&path.to_string_lossy()),
                                None => "Not installed".into(),
                            }),
                    ),
            )
            .child(div().h(px(1.)).bg(hsla(p.hairline)))
    }

    fn language_servers(&self, mut page: gpui_kit::Div, cx: &mut Context<Self>) -> gpui_kit::Div {
        let p = &self.palette;
        let npm = self.servers.as_ref().is_none_or(|s| s.npm);
        page = page
            .child(self.page_title("Language Servers"))
            .child(
                div()
                    .pt(px(2.))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(
                        "Completions, diagnostics, go to definition and formatting come from these.",
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(18.))
                    .pb(px(4.))
                    .child(self.section_title("Managed by Impulse".into()).flex_1())
                    .when(self.installing, |d| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_tertiary))
                                .child("Installing\u{2026}"),
                        )
                    })
                    .child(
                        div()
                            .id("install-all-wrap")
                            .tooltip(move |window, cx| {
                                Tooltip::new(if npm {
                                    "Install or update the web language servers with npm"
                                } else {
                                    "npm is not installed"
                                })
                                .build(window, cx)
                            })
                            .child(
                                chrome_button(
                                    "install-all",
                                    "Install All",
                                    None,
                                    ButtonKind::Secondary,
                                    !npm || self.installing,
                                    p,
                                )
                                .when(npm && !self.installing, |b| {
                                    b.on_click(
                                        cx.listener(|view, _, _, cx| view.install_servers(cx)),
                                    )
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .pb(px(6.))
                    .text_size(px(11.5))
                    .text_color(hsla(if npm { p.text_secondary } else { p.warning }))
                    .child(if npm {
                        "Installed with npm into Impulse's own folder."
                    } else {
                        "Install Node.js (npm) to manage these."
                    }),
            )
            .children(self.install_message.as_ref().map(|(text, failed)| {
                div()
                    .pb(px(6.))
                    .text_size(px(11.5))
                    .text_color(hsla(if *failed { p.danger } else { p.success }))
                    .child(text.clone())
            }));
        if let Some(servers) = &self.servers {
            for status in &servers.managed {
                page = page.child(self.server_row(status));
            }
        }
        page = page
            .child(
                self.section_title("From your system".into())
                    .pt(px(18.))
                    .pb(px(4.)),
            )
            .child(
                div()
                    .pb(px(6.))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(if cfg!(target_os = "macos") {
                        "Install these with your package manager (Homebrew, rustup, go, \u{2026})."
                    } else {
                        "Install these with your package manager (apt, dnf, rustup, go, \u{2026})."
                    }),
            );
        if let Some(servers) = &self.servers {
            for status in &servers.system {
                page = page.child(self.server_row(status));
            }
        }
        page
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.category == Category::LanguageServers && self.servers.is_none() {
            self.reload_servers(cx);
        }
        let p = &self.palette;
        div()
            .id("settings")
            .track_focus(&self.focus)
            .key_context("Settings")
            .flex()
            .size_full()
            .bg(hsla(p.content))
            .child(self.sidebar(window, cx))
            .child(div().w(px(1.)).h_full().flex_none().bg(hsla(p.hairline)))
            .child(self.content(window, cx))
    }
}

// MARK: Helpers

/// An element id for one setting's part.
fn named(part: &str, key: &str) -> ElementId {
    ElementId::Name(format!("{part}-{key}").into())
}

fn is_commit(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
}

/// Put `text` in the field, unless it has the keyboard (someone's typing).
pub(crate) fn set_unless_editing(
    state: &Entity<InputState>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let field = state.read(cx);
    if field.value() == text || field.focus_handle(cx).is_focused(window) {
        return;
    }
    let text = text.to_string();
    state.update(cx, |state, cx| state.set_value(text, window, cx));
}

pub(crate) fn text_input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

/// Save a field's text with `apply` on Return or when focus leaves.
fn commit_on<V: 'static>(
    state: &Entity<InputState>,
    cx: &mut Context<V>,
    apply: impl Fn(String, &mut Settings) + 'static,
) -> Subscription {
    cx.subscribe(state, move |_, state, event: &InputEvent, cx| {
        if is_commit(event) {
            let text = state.read(cx).value().to_string();
            SettingsStore::update(cx, |s| apply(text, s));
        }
    })
}

/// A rounded-border `NSTextField` with mono text (the Swift settings' and
/// project setup's fields): 22 high, the text field color.
pub(crate) fn mono_field(state: &Entity<InputState>) -> TextField {
    TextField {
        state: state.clone(),
        mono: true,
        style: gpui_kit::StyleRefinement::default(),
    }
}

/// The same with the UI font.
pub(crate) fn text_field(state: &Entity<InputState>) -> TextField {
    TextField {
        mono: false,
        ..mono_field(state)
    }
}

/// A pop-up button's frame (Swift's `Picker`): filled, 22 high, with
/// NSPopUpButton's up-and-down chevrons at its trailing edge in the label
/// color (GPUI Kit's `Select` draws its icon extra small in the muted
/// color, so `popup` leaves that slot empty and the frame draws them); the
/// `Select` inside it goes without its own look.
pub(crate) fn popup_frame(p: &ChromePalette) -> gpui_kit::Div {
    div()
        .relative()
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(hsla(p.raised))
        .border_1()
        .border_color(hsla(p.hairline))
        // Lucide's chevrons fill 10 by 16 of its 24: at 16 points they're
        // SF Symbols' 7 by 11, their trailing edge 9 in from the frame's.
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(4.))
                .flex()
                .items_center()
                .child(icon("chevrons-up-down", 16., p.text)),
        )
}

/// An icon that draws nothing (`popup`'s chevron slot).
const EMPTY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"></svg>"#;

/// The `Select` for a `popup_frame`.
pub(crate) fn popup<D>(state: &Entity<SelectState<D>>) -> Select<D>
where
    D: gpui_kit::component::select::SelectDelegate + 'static,
{
    Select::new(state)
        .small()
        .appearance(false)
        // An empty slot where `popup_frame` draws the chevrons.
        .icon(gpui_kit::component::Icon::empty().data(EMPTY_SVG))
        .w_full()
        .h_full()
        .text_size(px(13.))
}

#[derive(IntoElement)]
pub(crate) struct TextField {
    state: Entity<InputState>,
    mono: bool,
    style: gpui_kit::StyleRefinement,
}

impl Styled for TextField {
    fn style(&mut self) -> &mut gpui_kit::StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::ActiveTheme as _;
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let theme = cx.theme();
        let mut field = div()
            .h(px(22.))
            .flex()
            .items_center()
            .px(px(6.))
            // `.roundedBorder` on macOS 26: 6-point corners and a faint
            // hairline (`ChromePalette.hairline_strong`, GPUI Kit's `input`).
            .rounded(px(metrics::RADIUS))
            .border_1()
            // The hairline turns into the focus ring (`ChromePalette`'s,
            // GPUI Kit's `ring`).
            .border_color(if focused { theme.ring } else { theme.input })
            .bg(theme.sidebar)
            .child(
                Input::new(&self.state)
                    .small()
                    .appearance(false)
                    .px_0()
                    .when(self.mono, |input| {
                        input.font_family(MONO_FONT).text_size(px(12.))
                    }),
            );
        gpui_kit::Refineable::refine(field.style(), &self.style);
        field
    }
}

// MARK: Theme Studio Helpers

/// A 2px concentric outer selection halo around a `border_1()` element.
///
/// GPUI's `paint_drop_shadows` dilates `bounds` by `spread_radius` without
/// expanding `corner_radii` (and omits an anti-aliasing margin when
/// `blur_radius == 0`), which produces bulging, non-concentric corners on
/// rounded cards and squared-off ends on `.rounded_full()` pills while also
/// filling behind semi-transparent backgrounds. An absolutely-positioned
/// `border_2()` quad inset by `-3px` from the parent's padding box sits flush
/// against the outer edge of the parent's `1px` border with true concentric
/// radii and quad anti-aliasing.
fn selection_ring(outer_radius: Option<f32>, color: Rgba) -> impl IntoElement {
    let ring = div()
        .absolute()
        .top(px(-3.))
        .bottom(px(-3.))
        .left(px(-3.))
        .right(px(-3.))
        .border_2()
        .border_color(hsla(color));
    match outer_radius {
        Some(r) => ring.rounded(px(r)),
        None => ring.rounded_full(),
    }
}

/// Miniature rounded swatch chip filled with `theme.bg` holding 3 dots
/// (`accent`, `magenta`, `green`).
fn swatch_chip(theme: &ResolvedTheme) -> impl IntoElement {
    let bg = Rgba::from_hex(&theme.bg);
    let fg = Rgba::from_hex(&theme.fg);
    let dots = [
        Rgba::from_hex(&theme.accent),
        Rgba::from_hex(&theme.magenta),
        Rgba::from_hex(&theme.green),
    ];
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.5))
        .px(px(5.))
        .py(px(3.5))
        .rounded_full()
        .bg(hsla(bg))
        .border_1()
        .border_color(hsla(fg.opacity(0.20)))
        .children(
            dots.into_iter()
                .map(|c| div().size(px(6.)).rounded_full().bg(hsla(c))),
        )
}

/// Load all built-in and user themes with a single directory scan.
pub(crate) fn load_all_themes() -> Vec<(String, ResolvedTheme, bool)> {
    let user_themes: HashMap<String, PathBuf> = impulse_kit::theme::discover_user_themes()
        .into_iter()
        .collect();
    let builtins = impulse_kit::theme::builtin_theme_names();
    let mut ids: Vec<String> = builtins.iter().map(|s| (*s).to_string()).collect();
    let mut extra: Vec<String> = user_themes
        .keys()
        .filter(|id| !builtins.contains(&id.as_str()))
        .cloned()
        .collect();
    extra.sort();
    ids.extend(extra);

    ids.into_iter()
        .map(|id| {
            let is_custom = user_themes.contains_key(&id);
            let resolved = user_themes
                .get(&id)
                .and_then(|path| impulse_kit::theme::load_user_theme(path).ok())
                .or_else(|| impulse_kit::theme::builtin_theme(&id))
                .unwrap_or_else(|| {
                    impulse_kit::theme::builtin_theme("nord").expect("builtin nord theme")
                });
            (id, resolved, is_custom)
        })
        .collect()
}

fn load_theme_entries() -> Vec<ThemeEntry> {
    load_all_themes()
        .into_iter()
        .map(|(id, resolved, is_custom)| ThemeEntry {
            id,
            resolved,
            is_custom,
        })
        .collect()
}

fn filter_themes<'a>(
    entries: &'a [ThemeEntry],
    filter: ThemeFilter,
    query: &str,
) -> Vec<&'a ThemeEntry> {
    let needle = query.trim().to_lowercase();
    entries
        .iter()
        .filter(|entry| match filter {
            ThemeFilter::All => true,
            ThemeFilter::Dark => !entry.resolved.is_light,
            ThemeFilter::Light => entry.resolved.is_light,
            ThemeFilter::Custom => entry.is_custom,
        })
        .filter(|entry| {
            if needle.is_empty() {
                return true;
            }
            let variant = if entry.resolved.is_light {
                "light"
            } else {
                "dark"
            };
            entry.resolved.name.to_lowercase().contains(&needle)
                || entry.id.to_lowercase().contains(&needle)
                || variant == needle
                || (entry.is_custom && "custom".contains(&needle))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpecimenToken {
    Plain,
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Operator,
    Delimiter,
}

struct SpecimenPart {
    text: &'static str,
    token: SpecimenToken,
}

const SPECIMEN_PARTS: &[SpecimenPart] = &[
    SpecimenPart {
        text: "pub",
        token: SpecimenToken::Keyword,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "fn",
        token: SpecimenToken::Keyword,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "launch_task",
        token: SpecimenToken::Function,
    },
    SpecimenPart {
        text: "(",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "branch",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: ":",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "&",
        token: SpecimenToken::Operator,
    },
    SpecimenPart {
        text: "str",
        token: SpecimenToken::Type,
    },
    SpecimenPart {
        text: ")",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "->",
        token: SpecimenToken::Operator,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "Result",
        token: SpecimenToken::Type,
    },
    SpecimenPart {
        text: "<",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "Workspace",
        token: SpecimenToken::Type,
    },
    SpecimenPart {
        text: ">",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "{",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "\n    ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "let",
        token: SpecimenToken::Keyword,
    },
    SpecimenPart {
        text: " wt ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "=",
        token: SpecimenToken::Operator,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "create_worktree",
        token: SpecimenToken::Function,
    },
    SpecimenPart {
        text: "(",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "branch",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: ",",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "\".impulse/project.toml\"",
        token: SpecimenToken::String,
    },
    SpecimenPart {
        text: ")",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "?",
        token: SpecimenToken::Operator,
    },
    SpecimenPart {
        text: ";",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "\n    ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "notify",
        token: SpecimenToken::Function,
    },
    SpecimenPart {
        text: "(",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: "\"Ready to finish\"",
        token: SpecimenToken::String,
    },
    SpecimenPart {
        text: ",",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "42",
        token: SpecimenToken::Number,
    },
    SpecimenPart {
        text: ")",
        token: SpecimenToken::Delimiter,
    },
    SpecimenPart {
        text: " ",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "// zero-touch GPU chrome",
        token: SpecimenToken::Comment,
    },
    SpecimenPart {
        text: "\n",
        token: SpecimenToken::Plain,
    },
    SpecimenPart {
        text: "}",
        token: SpecimenToken::Delimiter,
    },
];

fn specimen_token_color(theme: &ResolvedTheme, token: SpecimenToken) -> Rgba {
    match token {
        SpecimenToken::Plain => Rgba::from_hex(&theme.fg),
        SpecimenToken::Keyword => Rgba::from_hex(&theme.syntax_keyword),
        SpecimenToken::Function => Rgba::from_hex(&theme.syntax_function),
        SpecimenToken::Type => Rgba::from_hex(&theme.syntax_type),
        SpecimenToken::String => Rgba::from_hex(&theme.syntax_string),
        SpecimenToken::Number => Rgba::from_hex(&theme.syntax_number),
        SpecimenToken::Comment => Rgba::from_hex(&theme.syntax_comment),
        SpecimenToken::Operator => Rgba::from_hex(&theme.syntax_operator),
        SpecimenToken::Delimiter => Rgba::from_hex(&theme.syntax_delimiter),
    }
}

fn build_specimen_runs(theme: &ResolvedTheme) -> (String, Vec<TextRun>) {
    let mut text = String::new();
    let mut runs = Vec::with_capacity(SPECIMEN_PARTS.len());
    let base_font = gpui_kit::font(MONO_FONT);
    let mut italic_font = gpui_kit::font(MONO_FONT);
    italic_font.style = FontStyle::Italic;
    for part in SPECIMEN_PARTS {
        text.push_str(part.text);
        let color = hsla(specimen_token_color(theme, part.token));
        let font = if part.token == SpecimenToken::Comment {
            italic_font.clone()
        } else {
            base_font.clone()
        };
        runs.push(TextRun {
            len: part.text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    (text, runs)
}

/// A 22pt icon button (the Swift `ChromeIconButton`).
pub(crate) fn icon_button(
    id: impl Into<gpui_kit::ElementId>,
    name: &'static str,
    help: &'static str,
    p: &ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(help)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded(px(metrics::RADIUS_SMALL))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(p.hover)))
        .tooltip(move |window, cx| Tooltip::new(help).build(window, cx))
        .child(icon(name, 12., p.text_secondary))
}

/// "+ Add" in the accent color.
pub(crate) fn add_button(id: &'static str, p: &ChromePalette) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(px(11.5))
        .text_color(hsla(p.accent))
        .cursor_pointer()
        .child(icon("plus", 11., p.accent))
        .child("Add")
}

/// A setting's value as its field shows it.
fn field_text(item: &SettingItem, settings: &Settings) -> String {
    let value = settings.get(item.key).unwrap_or(Value::Null);
    match &item.control {
        Control::Integer { zero_label, .. } => {
            let number = value.as_i64().unwrap_or(0);
            if number == 0 && zero_label.is_some() {
                String::new()
            } else {
                number.to_string()
            }
        }
        Control::Decimal { .. } => format!("{:.1}", value.as_f64().unwrap_or(0.0)),
        _ => value.as_str().unwrap_or_default().to_string(),
    }
}

/// A select's options and the value to select: the catalog's choices, the
/// themes, or the monospaced fonts, plus the current value when it's none
/// of them (an unknown value from settings.json stays selectable).
/// What a choice's pop-up shows for `current`.
fn choice_title(item: &SettingItem, current: &str) -> String {
    match &item.control {
        Control::Choice(options) => options
            .iter()
            .find(|(value, _)| *value == current)
            .map_or(current, |(_, label)| *label)
            .to_string(),
        Control::Theme => impulse_kit::theme::theme_display_name(current),
        _ => current.to_string(),
    }
}

fn choices_for(item: &SettingItem, current: &str, cx: &App) -> (Vec<Choice>, String) {
    let (mut choices, selected) = match &item.control {
        Control::Choice(options) => (
            options
                .iter()
                .map(|(value, label)| Choice::new(*value, *label))
                .collect::<Vec<_>>(),
            current.to_string(),
        ),
        Control::Theme => {
            let themes = impulse_kit::theme::available_themes();
            // Names typed by hand ("Tokyo_Night") select their theme.
            let normalize = |s: &str| s.to_lowercase().replace(['_', ' '], "-");
            let selected = themes
                .iter()
                .find(|t| normalize(t) == normalize(current))
                .cloned()
                .unwrap_or_else(|| current.to_string());
            (
                themes
                    .iter()
                    .map(|id| Choice::new(id.clone(), impulse_kit::theme::theme_display_name(id)))
                    .collect(),
                selected,
            )
        }
        _ => (
            monospace_fonts(cx)
                .into_iter()
                .map(|family| Choice::new(family.clone(), family))
                .collect(),
            current.to_string(),
        ),
    };
    if !choices.iter().any(|c| c.value == selected) {
        choices.insert(0, Choice::new(selected.clone(), selected.clone()));
    }
    (choices, selected)
}

/// Monospaced font families installed (and bundled): every family whose
/// narrow and wide glyphs advance alike. Worked out once.
fn monospace_fonts(cx: &App) -> Vec<String> {
    thread_local! {
        static FONTS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }
    if let Some(fonts) = FONTS.with(|f| f.borrow().clone()) {
        return fonts;
    }
    let system = cx.text_system();
    let size = px(16.);
    let fonts: Vec<String> = system
        .all_font_names()
        .into_iter()
        .filter(|name| !name.starts_with('.') && !name.is_empty())
        .filter(|name| {
            let id = system.resolve_font(&gpui_kit::font(name.clone()));
            let width = |c| system.advance(id, size, c).map(|s| s.width).ok();
            match (width('i'), width('W'), width('.')) {
                (Some(i), Some(w), Some(dot)) => i > px(0.) && i == w && i == dot,
                _ => false,
            }
        })
        .collect();
    FONTS.with(|f| *f.borrow_mut() = Some(fonts.clone()));
    fonts
}

/// Shell-style split for a "command arg arg" field (quotes group words).
pub(crate) fn split_command_line(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;
    for c in text.chars() {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            } else {
                current.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            in_token = true;
        } else if c.is_whitespace() {
            if in_token {
                parts.push(std::mem::take(&mut current));
            }
            in_token = false;
        } else {
            current.push(c);
            in_token = true;
        }
    }
    if in_token {
        parts.push(current);
    }
    parts
}

/// The inverse of `split_command_line`, for display.
pub(crate) fn join_command_line(parts: &[String]) -> String {
    if parts.iter().all(String::is_empty) {
        return String::new();
    }
    parts
        .iter()
        .map(|p| {
            if p.contains(' ') || p.is_empty() {
                format!("\"{p}\"")
            } else {
                p.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// MARK: Opening the tool tabs

impl Workbench {
    /// Show the active workspace's tool tab that `is_tool` picks, if it has
    /// one (a tool is one per workspace, as `TabManager.openTool` finds it).
    pub(crate) fn reveal_tool(
        &mut self,
        is_tool: impl Fn(&Surface) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Surface> {
        let workspace = self.workspace_mut();
        let (index, pane) = workspace
            .tabs
            .iter()
            .enumerate()
            .find_map(|(i, tab)| tab.pane_of(&is_tool).map(|pane| (i, pane)))?;
        self.leave_agent_activity(cx);
        let workspace = self.workspace_mut();
        workspace.active = index;
        workspace.tabs[index].focused = pane;
        let surface = workspace.tabs[index].panes[&pane].clone();
        self.notice = None;
        self.focus_active(window, cx);
        cx.notify();
        Some(surface)
    }

    /// Settings as a tab, searching for `query` when given.
    pub(crate) fn open_settings(
        &mut self,
        query: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match self.reveal_tool(|s| matches!(s, Surface::Settings(_)), window, cx) {
            Some(Surface::Settings(view)) => view,
            _ => {
                let palette = self.palette.clone();
                let view = cx.new(|cx| SettingsView::new(palette, window, cx));
                let index = self.active;
                self.add_tab(index, Surface::Settings(view.clone()), window, cx);
                view
            }
        };
        view.update(cx, |view, cx| match query {
            Some(query) => view.reveal(query, window, cx),
            None => view.focus(window, cx),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_joins_command_lines() {
        assert_eq!(
            split_command_line("swiftlint --fix \"{file}\" 'a b'"),
            vec!["swiftlint", "--fix", "{file}", "a b"]
        );
        assert_eq!(split_command_line("  "), Vec::<String>::new());
        assert_eq!(split_command_line("x \"\""), vec!["x", ""]);
        assert_eq!(
            join_command_line(&["fmt".into(), "a b".into(), String::new()]),
            "fmt \"a b\" \"\""
        );
    }

    #[test]
    fn filters_themes_by_variant_and_query() {
        let entries = vec![
            ThemeEntry {
                id: "nord".into(),
                resolved: impulse_kit::theme::get_theme("nord"),
                is_custom: false,
            },
            ThemeEntry {
                id: "tokyo-night".into(),
                resolved: impulse_kit::theme::get_theme("tokyo-night"),
                is_custom: false,
            },
            ThemeEntry {
                id: "harbor".into(),
                resolved: impulse_kit::theme::get_theme("harbor"),
                is_custom: false,
            },
            ThemeEntry {
                id: "my-custom".into(),
                resolved: impulse_kit::theme::get_theme("dracula"),
                is_custom: true,
            },
        ];

        assert_eq!(filter_themes(&entries, ThemeFilter::All, "").len(), 4);
        assert_eq!(filter_themes(&entries, ThemeFilter::Dark, "").len(), 3);
        let light = filter_themes(&entries, ThemeFilter::Light, "");
        assert_eq!(light.len(), 1);
        assert_eq!(light[0].id, "harbor");
        let custom = filter_themes(&entries, ThemeFilter::Custom, "");
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].id, "my-custom");

        // Case-insensitive query by display name and id.
        let by_name = filter_themes(&entries, ThemeFilter::All, "TOKYO");
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].id, "tokyo-night");

        // Query combined with variant filter.
        assert!(filter_themes(&entries, ThemeFilter::Light, "nord").is_empty());
        assert_eq!(filter_themes(&entries, ThemeFilter::Dark, "nord").len(), 1);
        assert!(filter_themes(&entries, ThemeFilter::All, "nonexistent").is_empty());
    }

    #[test]
    fn builds_specimen_runs_covering_all_syntax_tokens() {
        // Every requested syntax token kind must appear in SPECIMEN_PARTS.
        for required in [
            SpecimenToken::Plain,
            SpecimenToken::Keyword,
            SpecimenToken::Function,
            SpecimenToken::Type,
            SpecimenToken::String,
            SpecimenToken::Number,
            SpecimenToken::Comment,
            SpecimenToken::Operator,
            SpecimenToken::Delimiter,
        ] {
            assert!(
                SPECIMEN_PARTS.iter().any(|p| p.token == required),
                "missing specimen token {required:?}"
            );
        }

        for id in ["tokyo-night", "harbor"] {
            let theme = impulse_kit::theme::get_theme(id);
            let (code, runs) = build_specimen_runs(&theme);
            let total_len: usize = runs.iter().map(|r| r.len).sum();
            assert_eq!(total_len, code.len(), "runs must cover exact code length");
            assert_eq!(runs.len(), SPECIMEN_PARTS.len());

            // Verify comment run is italic and uses `syntax_comment`.
            let comment_idx = SPECIMEN_PARTS
                .iter()
                .position(|p| p.token == SpecimenToken::Comment)
                .expect("comment part");
            assert_eq!(runs[comment_idx].font.style, FontStyle::Italic);
            assert_eq!(
                runs[comment_idx].color,
                hsla(Rgba::from_hex(&theme.syntax_comment))
            );

            // Verify keyword run uses `syntax_keyword`.
            let kw_idx = SPECIMEN_PARTS
                .iter()
                .position(|p| p.token == SpecimenToken::Keyword)
                .expect("keyword part");
            assert_eq!(
                runs[kw_idx].color,
                hsla(Rgba::from_hex(&theme.syntax_keyword))
            );
        }
    }

    #[test]
    fn loads_all_builtin_themes_with_canonical_ids() {
        let entries = load_theme_entries();
        for alias in ["gruvbox-dark", "tokyonight", "rose-pine"] {
            let resolved = impulse_kit::theme::get_theme(alias);
            assert!(
                entries.iter().any(|e| e.id == resolved.id),
                "expected canonical id '{}' for alias '{alias}' in loaded entries",
                resolved.id
            );
        }
    }

    #[test]
    fn studio_theme_assignment_updates_manual_and_system_slots() {
        let mut s = Settings::default();
        // Manual mode sets color_scheme and remembers matching polarity slot.
        assign_studio_theme(&mut s, AppearanceSlot::Dark, "dracula".into(), false);
        assert_eq!(s.color_scheme, "dracula");
        assert_eq!(s.dark_color_scheme, "dracula");
        assert_eq!(s.light_color_scheme, "harbor");

        assign_studio_theme(&mut s, AppearanceSlot::Dark, "github-light".into(), true);
        assert_eq!(s.color_scheme, "github-light");
        assert_eq!(s.light_color_scheme, "github-light");
        assert_eq!(s.dark_color_scheme, "dracula");

        // Follow System mode edits only the selected target slot.
        s.appearance_mode = "system".into();
        assign_studio_theme(&mut s, AppearanceSlot::Dark, "tokyo-night".into(), false);
        assert_eq!(s.dark_color_scheme, "tokyo-night");
        assert_eq!(s.light_color_scheme, "github-light");
        assert_eq!(s.color_scheme, "github-light");

        assign_studio_theme(
            &mut s,
            AppearanceSlot::Light,
            "catppuccin-latte".into(),
            true,
        );
        assert_eq!(s.light_color_scheme, "catppuccin-latte");
        assert_eq!(s.dark_color_scheme, "tokyo-night");
    }
}
