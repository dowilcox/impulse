use super::*;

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
pub(super) fn selection_ring(outer_radius: Option<f32>, color: Rgba) -> impl IntoElement {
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
pub(super) fn swatch_chip(theme: &ResolvedTheme) -> impl IntoElement {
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

pub(super) fn load_theme_entries() -> Vec<ThemeEntry> {
    load_all_themes()
        .into_iter()
        .map(|(id, resolved, is_custom)| ThemeEntry {
            id,
            resolved,
            is_custom,
        })
        .collect()
}

pub(super) fn filter_themes<'a>(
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
pub(super) enum SpecimenToken {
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

pub(super) struct SpecimenPart {
    pub(super) text: &'static str,
    pub(super) token: SpecimenToken,
}

pub(super) const SPECIMEN_PARTS: &[SpecimenPart] = &[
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

pub(super) fn specimen_token_color(theme: &ResolvedTheme, token: SpecimenToken) -> Rgba {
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

pub(super) fn build_specimen_runs(theme: &ResolvedTheme) -> (String, Vec<TextRun>) {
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
pub(super) fn field_text(item: &SettingItem, settings: &Settings) -> String {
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
pub(super) fn choice_title(item: &SettingItem, current: &str) -> String {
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

pub(super) fn choices_for(item: &SettingItem, current: &str, cx: &App) -> (Vec<Choice>, String) {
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
pub(super) fn monospace_fonts(cx: &App) -> Vec<String> {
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
