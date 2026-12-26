//! Impulse's theme for GPUI Kit's own components (completion and hover
//! popovers, menus, scrollbars), so nothing in the window
//! shows GPUI Kit's default theme. Chrome colors come from `ChromePalette`,
//! syntax colors from the theme the way `themeToMonaco` maps them for Monaco.

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeColor, ThemeMode, ThemeRegistry, ThemeTokens};
use gpui_kit::{px, App, Global, Hsla};
use impulse_kit::chrome::{ChromePalette, Rgba};
use impulse_kit::settings::Settings;
use impulse_kit::theme::ResolvedTheme;
use serde_json::json;

fn hsla(c: Rgba) -> Hsla {
    gpui_kit::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

/// Complete snapshot of [`ResolvedTheme`] for equality checks (since
/// `ResolvedTheme` does not derive `PartialEq`). Serializing captures every
/// field automatically without breaking if fields are added to `ResolvedTheme`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ThemeFingerprint(String);

impl From<&ResolvedTheme> for ThemeFingerprint {
    fn from(theme: &ResolvedTheme) -> Self {
        Self(serde_json::to_string(theme).unwrap_or_else(|_| theme.id.clone()))
    }
}

/// Every input [`apply`] depends on, used to skip redundant re-application
/// across multiple open `Workbench` windows sharing the same theme and
/// appearance settings.
#[derive(Clone, Debug, PartialEq)]
struct AppliedThemeKey {
    theme: ThemeFingerprint,
    palette: ChromePalette,
    font_family: String,
    font_size: i64,
    bracket_pair_colorization: bool,
    highlight_current_line: bool,
}

impl AppliedThemeKey {
    fn new(theme: &ResolvedTheme, palette: &ChromePalette, settings: &Settings) -> Self {
        Self {
            theme: ThemeFingerprint::from(theme),
            palette: palette.clone(),
            font_family: settings.font_family.clone(),
            font_size: settings.font_size,
            bracket_pair_colorization: settings.bracket_pair_colorization,
            highlight_current_line: settings.highlight_current_line,
        }
    }
}

struct LastAppliedTheme(AppliedThemeKey);

impl Global for LastAppliedTheme {}

/// Builds the full [`ThemeColor`] struct from Impulse's resolved theme and
/// chrome palette. Every field is populated explicitly so no GPUI Kit default
/// (shadcn) color can leak into any widget.
fn build_theme_color(theme: &ResolvedTheme, p: &ChromePalette) -> ThemeColor {
    let text = hsla(p.text);
    let secondary_text = hsla(p.text_secondary);
    let tertiary_text = hsla(p.text_tertiary);
    let content = hsla(p.content);
    let panel = hsla(p.panel);
    let chrome = hsla(p.chrome);
    let raised = hsla(p.raised);
    let overlay_surface = hsla(p.overlay);
    let hairline = hsla(p.hairline);
    let hairline_strong = hsla(p.hairline_strong);
    let hover = hsla(p.hover);
    let selection = hsla(p.selection);
    let accent = hsla(p.accent);

    let primary = accent;
    let primary_hover = hsla(p.accent.mix(p.text, 0.12));
    let primary_active = hsla(p.accent.mix(p.text, 0.2));
    let primary_foreground = hsla(p.text_on_accent);

    let secondary = raised;
    let secondary_hover = hsla(p.raised.mix(p.text, 0.06));
    let secondary_active = hsla(p.raised.mix(p.text, 0.1));
    let secondary_foreground = text;

    let danger = hsla(p.danger);
    let danger_hover = hsla(p.danger.mix(p.text, 0.12));
    let danger_active = hsla(p.danger.mix(p.text, 0.2));
    let danger_foreground = hsla(p.danger.readable_text());

    let warning = hsla(p.warning);
    let warning_hover = hsla(p.warning.mix(p.text, 0.12));
    let warning_active = hsla(p.warning.mix(p.text, 0.2));
    let warning_foreground = hsla(p.warning.readable_text());

    let success = hsla(p.success);
    let success_hover = hsla(p.success.mix(p.text, 0.12));
    let success_active = hsla(p.success.mix(p.text, 0.2));
    let success_foreground = hsla(p.success.readable_text());

    let info = hsla(p.info);
    let info_hover = hsla(p.info.mix(p.text, 0.12));
    let info_active = hsla(p.info.mix(p.text, 0.2));
    let info_foreground = hsla(p.info.readable_text());

    let cyan_rgba = Rgba::from_hex(&theme.cyan);
    let cyan = hsla(cyan_rgba);
    let magenta = hsla(p.working);
    let light_tint = |color: Rgba| hsla(color.mix(Rgba::WHITE, 0.25));

    ThemeColor {
        accent: hover,
        accent_foreground: text,
        accordion: content,
        background: content,
        border: hairline,

        // Plain buttons are Swift's secondary ChromeButton: raised, with the
        // input color as their border.
        button: secondary,
        button_active: secondary_active,
        button_foreground: secondary_foreground,
        button_hover: secondary_hover,
        // Semantic buttons have colors of their own (the theme file's fallbacks
        // don't apply to colors set here): Create Task in the accent, Review's
        // Delete in danger, etc.
        button_danger: danger,
        button_danger_active: danger_active,
        button_danger_foreground: danger_foreground,
        button_danger_hover: danger_hover,
        button_info: info,
        button_info_active: info_active,
        button_info_foreground: info_foreground,
        button_info_hover: info_hover,
        button_primary: primary,
        button_primary_active: primary_active,
        button_primary_foreground: primary_foreground,
        button_primary_hover: primary_hover,
        button_secondary: secondary,
        button_secondary_active: secondary_active,
        button_secondary_foreground: secondary_foreground,
        button_secondary_hover: secondary_hover,
        button_success: success,
        button_success_active: success_active,
        button_success_foreground: success_foreground,
        button_success_hover: success_hover,
        button_warning: warning,
        button_warning_active: warning_active,
        button_warning_foreground: warning_foreground,
        button_warning_hover: warning_hover,

        group_box: panel,
        group_box_foreground: text,
        caret: hsla(Rgba::from_hex(&theme.cursor)),

        chart_1: info,
        chart_2: cyan,
        chart_3: success,
        chart_4: warning,
        chart_5: magenta,
        chart_bullish: success,
        chart_bearish: danger,
        chart_grid: hsla(p.hairline.opacity(0.6)),

        danger,
        danger_active,
        danger_foreground,
        danger_hover,

        description_list_label: panel,
        description_list_label_foreground: secondary_text,
        drag_border: hsla(p.accent.opacity(0.65)),
        drop_target: hsla(p.accent.opacity(0.2)),

        foreground: text,

        info,
        info_active,
        info_foreground,
        info_hover,

        input: hairline_strong,
        link: info,
        link_active: info_active,
        link_hover: info_hover,

        list: overlay_surface,
        list_active: selection,
        list_active_border: accent,
        list_even: overlay_surface,
        list_head: panel,
        list_hover: hover,

        muted: raised,
        // Placeholders, disabled menu items, hints and the editor widgets'
        // descriptions: Swift's tertiary text (the system placeholder color's
        // place). The secondary color is brighter than body text in some themes
        // (Nord's fg_muted), which would make placeholders stand out.
        muted_foreground: tertiary_text,

        popover: hsla(p.overlay.mix(p.text, 0.02)),
        popover_foreground: text,

        primary,
        primary_active,
        primary_foreground,
        primary_hover,

        progress_bar: accent,
        ring: hsla(p.focus_ring),

        scrollbar: hsla(Rgba::BLACK.opacity(0.0)),
        scrollbar_thumb: hsla(p.text.opacity(0.2)),
        scrollbar_thumb_hover: hsla(p.text.opacity(0.35)),

        secondary,
        secondary_active,
        secondary_foreground,
        secondary_hover,

        selection: hsla(p.selection_strong),

        sidebar: panel,
        sidebar_accent: selection,
        sidebar_accent_foreground: text,
        sidebar_border: hairline,
        sidebar_foreground: text,
        sidebar_primary: accent,
        sidebar_primary_foreground: primary_foreground,

        skeleton: raised,
        slider_bar: accent,
        slider_thumb: primary_foreground,

        success,
        success_foreground,
        success_hover,
        success_active,

        switch: hairline_strong,
        switch_thumb: content,

        tab: chrome,
        tab_active: raised,
        tab_active_foreground: text,
        tab_bar: chrome,
        tab_bar_segmented: raised,
        tab_foreground: secondary_text,

        table: overlay_surface,
        table_active: selection,
        table_active_border: accent,
        table_even: overlay_surface,
        table_head: panel,
        table_head_foreground: secondary_text,
        table_foot: panel,
        table_foot_foreground: secondary_text,
        table_hover: hover,
        table_row_border: hairline,

        title_bar: chrome,
        title_bar_border: hairline,
        status_bar: chrome,
        status_bar_border: hairline,

        warning,
        warning_active,
        warning_hover,
        warning_foreground,

        // A Mac sheet doesn't dim the window under it (the backdrop still
        // takes the clicks); Linux dialogs keep GPUI Kit's dimming.
        overlay: hsla(Rgba::BLACK.opacity(if cfg!(target_os = "macos") { 0.0 } else { 0.3 })),
        window_border: hairline_strong,

        red: danger,
        red_light: light_tint(p.danger),
        green: success,
        green_light: light_tint(p.success),
        blue: info,
        blue_light: light_tint(p.info),
        yellow: warning,
        yellow_light: light_tint(p.warning),
        magenta,
        magenta_light: light_tint(p.working),
        cyan,
        cyan_light: light_tint(cyan_rgba),
    }
}

/// `settings` gives the editor's font (`font_family`, `font_size`), bracket
/// colorization, and current-line highlight preference.
pub fn apply(theme: &ResolvedTheme, p: &ChromePalette, settings: &Settings, cx: &mut App) {
    let key = AppliedThemeKey::new(theme, p, settings);
    if cx
        .try_global::<LastAppliedTheme>()
        .is_some_and(|last| last.0 == key)
    {
        return;
    }

    let mode = if theme.is_light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };

    // Ensure the global `Theme` exists (matching `Theme::change`'s lazy init
    // when called outside `gpui_kit::init`), without calling `Theme::change`
    // which would load shadcn defaults and trigger a redundant `sync_base` +
    // `refresh_windows` before we overwrite every field below.
    if !cx.has_global::<Theme>() {
        let mut init_theme = Theme::default();
        if let Some(registry) = cx.try_global::<ThemeRegistry>() {
            init_theme.light_theme = registry.default_light_theme().clone();
            init_theme.dark_theme = registry.default_dark_theme().clone();
        }
        cx.set_global(init_theme);
    }

    let colors = build_theme_color(theme, p);
    let tokens = ThemeTokens::from(&colors);
    let editor_highlight = highlight_theme(theme, false, settings.bracket_pair_colorization).into();
    let review_highlight = std::sync::Arc::new(highlight_theme(theme, true, false));

    let k = Theme::global_mut(cx);
    k.mode = mode;
    k.font_family = "Inter".into();
    k.font_size = px(13.);
    k.mono_font_family = crate::settings::fonts::family(&settings.font_family);
    k.mono_font_size = px(settings.font_size as f32);
    k.radius = px(impulse_kit::chrome::metrics::RADIUS);
    k.radius_lg = px(impulse_kit::chrome::metrics::RADIUS_LARGE);
    k.colors = colors;
    k.tokens = tokens;
    // Monaco's suggest widget shows each item's kind (`suggest.showIcons`).
    // The icons come from `CompletionIconAssets`, behind the app's assets.
    k.completion_menu.show_icons = true;
    k.highlight_theme = editor_highlight;

    // Review colors code as highlight.js does, function names included.
    cx.set_global(ReviewHighlight(review_highlight));
    cx.set_global(crate::editor::markdown_view::MarkdownColors::new(theme));
    cx.set_global(crate::editor::markdown_view::MermaidColors::new(theme));
    cx.set_global(EditorBackdrop {
        background: hsla(Rgba::from_hex(&theme.bg)),
        current_line: settings
            .highlight_current_line
            .then(|| hsla(Rgba::from_hex(&theme.bg_highlight))),
        widget: hsla(Rgba::from_hex(&theme.bg_dark)),
    });
    // The editor's find bar is drawn in the chrome's colors.
    cx.set_global(crate::editor::find_bar::ChromeTheme {
        theme: theme.clone(),
        palette: p.clone(),
    });
    cx.set_global(crate::editor::git::GitColors {
        added: hsla(p.git_added),
        modified: hsla(p.git_modified),
        deleted: hsla(p.git_deleted),
    });
    cx.set_global(LastAppliedTheme(key));

    Theme::sync_base(cx);
    cx.refresh_windows();
}

/// What code editors are painted over: the theme's background, and the
/// current line's while the editor has focus (`highlight_current_line`).
#[derive(Clone, Copy)]
pub(crate) struct EditorBackdrop {
    pub background: gpui_kit::Hsla,
    pub current_line: Option<gpui_kit::Hsla>,
    /// Monaco's `editorWidget.background`: the git peek's and the Diff
    /// View bar's.
    pub widget: gpui_kit::Hsla,
}

impl gpui_kit::Global for EditorBackdrop {}

/// Review's syntax colors (`highlight_theme` with function names colored).
#[derive(Clone)]
pub(crate) struct ReviewHighlight(pub std::sync::Arc<HighlightTheme>);

impl gpui_kit::Global for ReviewHighlight {}

/// Impulse's theme as GPUI Kit's highlight theme (Zed's theme format), with
/// the scopes `themeToMonaco` colors. Monaco's tokenizers leave function
/// names plain and color operators as delimiters, so the editor does too;
/// `functions` colors them, as highlight.js does in Review. With
/// `colored_brackets` the brackets take no syntax color: their pair colors
/// are text decorations, and GPUI's `combine_highlights` lets a syntax
/// color and a decoration's win in no set order where they meet.
fn highlight_theme(
    theme: &ResolvedTheme,
    functions: bool,
    colored_brackets: bool,
) -> HighlightTheme {
    let style = |color: &str| json!({ "color": color });
    let italic = |color: &str| json!({ "color": color, "font_style": "italic" });
    let syntax: serde_json::Map<String, serde_json::Value> = [
        ("comment", italic(&theme.syntax_comment)),
        ("comment_doc", italic(&theme.syntax_comment)),
        ("keyword", style(&theme.syntax_keyword)),
        ("boolean", style(&theme.syntax_constant)),
        ("constant", style(&theme.syntax_constant)),
        ("number", style(&theme.syntax_number)),
        ("string", style(&theme.syntax_string)),
        ("string.escape", style(&theme.syntax_escape)),
        ("string.regex", style(&theme.syntax_regexp)),
        ("string.special", style(&theme.syntax_string)),
        (
            "operator",
            style(if functions {
                &theme.syntax_operator
            } else {
                &theme.syntax_delimiter
            }),
        ),
        ("type", style(&theme.syntax_type)),
        ("constructor", style(&theme.syntax_type)),
        ("enum", style(&theme.syntax_type)),
        (
            "function",
            style(if functions {
                &theme.syntax_function
            } else {
                &theme.fg
            }),
        ),
        ("attribute", style(&theme.syntax_attribute)),
        ("tag", style(&theme.syntax_tag)),
        ("property", style(&theme.syntax_variable)),
        ("variable", style(&theme.syntax_variable)),
        ("variable.special", style(&theme.syntax_keyword)),
        ("label", style(&theme.syntax_attribute)),
        ("punctuation", style(&theme.syntax_delimiter)),
        ("punctuation.delimiter", style(&theme.syntax_delimiter)),
        ("link_uri", style(&theme.syntax_link)),
        ("link_text", style(&theme.syntax_link)),
        ("title", style(&theme.syntax_keyword)),
    ]
    .into_iter()
    .chain(
        crate::settings::base_rules::colors(theme)
            .into_iter()
            .map(|(scope, color)| (scope, style(color))),
    )
    // An empty style, not none: a missing one falls back to `punctuation`.
    .chain(std::iter::once((
        "punctuation.bracket",
        if colored_brackets {
            json!({})
        } else {
            style(&theme.syntax_delimiter)
        },
    )))
    .map(|(scope, style)| (scope.to_string(), style))
    .collect();
    let highlight = json!({
        "name": theme.name,
        "appearance": if theme.is_light { "light" } else { "dark" },
        "style": {
            // Code editors paint no background or current line of their
            // own: the editor tab paints both under them, the current line
            // only while it has focus (Monaco's
            // renderLineHighlightOnlyWhenFocus). The gutter stays opaque.
            "editor.background": "#00000000",
            "editor.gutter.background": theme.bg,
            "editor.foreground": theme.fg,
            "editor.line_number": theme.fg_comment,
            "editor.active_line_number": theme.fg,
            "editor.invisible": theme.fg_comment,
            // The completion, code action and hover popovers: Monaco's
            // `editorSuggestWidget.background` and
            // `editorHoverWidget.background`.
            "editor.popover.background": theme.bg_dark,
            "error": theme.red,
            "warning": theme.yellow,
            "info": theme.blue,
            "hint": theme.fg_comment,
            "syntax": syntax,
        }
    });
    serde_json::from_value(highlight).unwrap_or_else(|error| {
        log::warn!("theme {}: {error}", theme.id);
        if theme.is_light {
            (*HighlightTheme::default_light()).clone()
        } else {
            (*HighlightTheme::default_dark()).clone()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applied_theme_key_matches_identical_inputs_and_ignores_unrelated_settings() {
        let theme = impulse_kit::theme::builtin_theme("nord").unwrap();
        let palette = ChromePalette::new(&theme, false);
        let settings = Settings::default();

        let key = AppliedThemeKey::new(&theme, &palette, &settings);
        assert_eq!(key, AppliedThemeKey::new(&theme, &palette, &settings));

        let mut unrelated = settings.clone();
        unrelated.tab_width += 2;
        unrelated.sidebar_visible = !unrelated.sidebar_visible;
        assert_eq!(key, AppliedThemeKey::new(&theme, &palette, &unrelated));
    }

    #[test]
    fn applied_theme_key_detects_theme_palette_and_setting_changes() {
        let theme = impulse_kit::theme::builtin_theme("harbor").unwrap();
        let palette = ChromePalette::new(&theme, false);
        let settings = Settings::default();
        let baseline = AppliedThemeKey::new(&theme, &palette, &settings);

        // Contrast toggle changes ChromePalette even for the same ResolvedTheme.
        let high_contrast = ChromePalette::new(&theme, true);
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&theme, &high_contrast, &settings)
        );

        // Edited colors with the same theme ID still invalidate the key.
        let mut edited_bg = theme.clone();
        edited_bg.bg = "#123456".into();
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_bg, &palette, &settings)
        );

        let mut edited_cursor = theme.clone();
        edited_cursor.cursor = "#ff00ff".into();
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_cursor, &palette, &settings)
        );

        let mut edited_syntax = theme.clone();
        edited_syntax.syntax_keyword = "#00ffaa".into();
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_syntax, &palette, &settings)
        );

        let mut edited_cyan = theme.clone();
        edited_cyan.cyan = "#00ccff".into();
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_cyan, &palette, &settings)
        );

        // Settings read by `kit_theme::apply`.
        let mut changed_font = settings.clone();
        changed_font.font_family = "Fira Code".into();
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&theme, &palette, &changed_font)
        );

        let mut changed_size = settings.clone();
        changed_size.font_size += 1;
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&theme, &palette, &changed_size)
        );

        let mut changed_brackets = settings.clone();
        changed_brackets.bracket_pair_colorization = !settings.bracket_pair_colorization;
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&theme, &palette, &changed_brackets)
        );

        let mut changed_line = settings.clone();
        changed_line.highlight_current_line = !settings.highlight_current_line;
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&theme, &palette, &changed_line)
        );
    }

    #[test]
    fn applied_theme_key_detects_color_edits_on_same_custom_theme_id() {
        let mut custom = impulse_kit::theme::builtin_theme("nord").unwrap();
        custom.id = "my-custom-theme".into();
        custom.name = "My Custom Theme".into();

        let settings = Settings::default();
        let palette = ChromePalette::new(&custom, false);
        let baseline = AppliedThemeKey::new(&custom, &palette, &settings);

        // Unchanged custom theme produces an equal key.
        assert_eq!(
            baseline,
            AppliedThemeKey::new(
                &custom.clone(),
                &ChromePalette::new(&custom, false),
                &settings
            )
        );

        // Editing `bg` on the same custom theme ID produces a different key.
        let mut edited_bg = custom.clone();
        edited_bg.bg = "#123456".into();
        let edited_bg_palette = ChromePalette::new(&edited_bg, false);
        assert_eq!(edited_bg.id, custom.id);
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_bg, &edited_bg_palette, &settings)
        );

        // Editing `accent` on the same custom theme ID produces a different key.
        let mut edited_accent = custom.clone();
        edited_accent.accent = "#ff5500".into();
        let edited_accent_palette = ChromePalette::new(&edited_accent, false);
        assert_eq!(edited_accent.id, custom.id);
        assert_ne!(
            baseline,
            AppliedThemeKey::new(&edited_accent, &edited_accent_palette, &settings)
        );
    }

    #[test]
    fn build_theme_color_populates_semantic_buttons_and_meets_wcag_aa() {
        for name in impulse_kit::theme::builtin_theme_names() {
            let theme = impulse_kit::theme::builtin_theme(name).unwrap();
            for increase_contrast in [false, true] {
                let p = ChromePalette::new(&theme, increase_contrast);
                let c = build_theme_color(&theme, &p);

                // Semantic buttons mirror their semantic surface colors.
                assert_eq!(c.button_danger, c.danger);
                assert_eq!(c.button_danger_hover, c.danger_hover);
                assert_eq!(c.button_danger_active, c.danger_active);
                assert_eq!(c.button_danger_foreground, c.danger_foreground);

                assert_eq!(c.button_warning, c.warning);
                assert_eq!(c.button_warning_hover, c.warning_hover);
                assert_eq!(c.button_warning_active, c.warning_active);
                assert_eq!(c.button_warning_foreground, c.warning_foreground);

                assert_eq!(c.button_success, c.success);
                assert_eq!(c.button_success_hover, c.success_hover);
                assert_eq!(c.button_success_active, c.success_active);
                assert_eq!(c.button_success_foreground, c.success_foreground);

                assert_eq!(c.button_info, c.info);
                assert_eq!(c.button_info_hover, c.info_hover);
                assert_eq!(c.button_info_active, c.info_active);
                assert_eq!(c.button_info_foreground, c.info_foreground);

                // Semantic foregrounds meet WCAG AA (>= 4.5:1) on their fills.
                for (label, bg) in [
                    ("danger", p.danger),
                    ("warning", p.warning),
                    ("success", p.success),
                    ("info", p.info),
                    ("accent", p.accent),
                ] {
                    let ratio = bg.readable_text().contrast_ratio(bg);
                    assert!(
                        ratio >= 4.5,
                        "{name} (contrast={increase_contrast}): {label} foreground ratio {ratio:.2} < 4.5"
                    );
                }

                // Previously-unset ThemeColor fields are populated (non-transparent).
                for (label, color) in [
                    ("accordion", c.accordion),
                    ("group_box", c.group_box),
                    ("group_box_foreground", c.group_box_foreground),
                    ("description_list_label", c.description_list_label),
                    (
                        "description_list_label_foreground",
                        c.description_list_label_foreground,
                    ),
                    ("drag_border", c.drag_border),
                    ("drop_target", c.drop_target),
                    ("progress_bar", c.progress_bar),
                    ("skeleton", c.skeleton),
                    ("slider_bar", c.slider_bar),
                    ("slider_thumb", c.slider_thumb),
                    ("switch", c.switch),
                    ("switch_thumb", c.switch_thumb),
                    ("tab_bar_segmented", c.tab_bar_segmented),
                    ("table", c.table),
                    ("table_head", c.table_head),
                    ("table_foot", c.table_foot),
                    ("chart_1", c.chart_1),
                    ("chart_bullish", c.chart_bullish),
                    ("chart_bearish", c.chart_bearish),
                    ("chart_grid", c.chart_grid),
                    ("red_light", c.red_light),
                    ("green_light", c.green_light),
                    ("blue_light", c.blue_light),
                    ("yellow_light", c.yellow_light),
                    ("magenta_light", c.magenta_light),
                    ("cyan_light", c.cyan_light),
                ] {
                    assert!(
                        color.a > 0.0,
                        "{name} (contrast={increase_contrast}): {label} should be populated"
                    );
                }
            }
        }
    }
}
