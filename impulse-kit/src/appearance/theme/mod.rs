use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// TOML schema types (what theme authors write)
// ---------------------------------------------------------------------------

/// Top-level structure of a `.toml` theme file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeFile {
    pub name: String,
    /// `"dark"` or `"light"`.
    pub variant: String,
    pub palette: ThemePalette,
    #[serde(default)]
    pub ui: SemanticUI,
    #[serde(default)]
    pub syntax: SemanticSyntax,
    pub terminal: Option<TerminalPalette>,
}

/// The core color palette: 10 required hues plus 4 optional derived shades.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemePalette {
    pub bg: String,
    pub fg: String,
    pub accent: String,
    pub red: String,
    pub orange: String,
    pub yellow: String,
    pub green: String,
    pub cyan: String,
    pub blue: String,
    pub magenta: String,
    /// Darker surface shade, derived from `bg` if omitted.
    #[serde(default)]
    pub surface: Option<String>,
    /// Lighter overlay shade, derived from `bg` if omitted.
    #[serde(default)]
    pub overlay: Option<String>,
    /// Muted foreground, derived from `fg` if omitted.
    #[serde(default)]
    pub muted: Option<String>,
    /// Subtle foreground (comments), derived from `fg` if omitted.
    #[serde(default)]
    pub subtle: Option<String>,
}

/// Semantic UI color overrides. All fields optional, derived from palette.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticUI {
    pub bg_dark: Option<String>,
    pub bg_highlight: Option<String>,
    pub bg_surface: Option<String>,
    pub border: Option<String>,
    pub fg_muted: Option<String>,
    pub fg_comment: Option<String>,
    pub selection: Option<String>,
    pub cursor: Option<String>,
    pub git_added: Option<String>,
    pub git_modified: Option<String>,
    pub git_deleted: Option<String>,
    pub git_renamed: Option<String>,
    pub git_conflict: Option<String>,
    pub git_ignored: Option<String>,
    /// Content-surface presentation: `"flat"` (default) renders the
    /// terminal/editor area edge-to-edge; `"card"` floats it as a rounded
    /// card with a soft shadow on the `bg_dark` canvas (Harbor style).
    pub surface_style: Option<String>,
}

/// Semantic syntax color overrides. All fields optional, derived from palette.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticSyntax {
    pub keyword: Option<String>,
    pub function: Option<String>,
    pub r#type: Option<String>,
    pub string: Option<String>,
    pub number: Option<String>,
    pub constant: Option<String>,
    pub comment: Option<String>,
    pub operator: Option<String>,
    pub tag: Option<String>,
    pub attribute: Option<String>,
    pub variable: Option<String>,
    pub delimiter: Option<String>,
    pub escape: Option<String>,
    pub regexp: Option<String>,
    pub link: Option<String>,
}

/// 16-color terminal palette, compatible with Alacritty/Ghostty/Kitty.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalPalette {
    pub black: String,
    pub red: String,
    pub green: String,
    pub yellow: String,
    pub blue: String,
    pub magenta: String,
    pub cyan: String,
    pub white: String,
    pub bright_black: String,
    pub bright_red: String,
    pub bright_green: String,
    pub bright_yellow: String,
    pub bright_blue: String,
    pub bright_magenta: String,
    pub bright_cyan: String,
    pub bright_white: String,
}

// ---------------------------------------------------------------------------
// Resolved theme (what consumers use: no Options, all fields populated)
// ---------------------------------------------------------------------------

/// Fully resolved theme with every field populated. This is the type that
/// frontends, the Monaco converter, and the FFI layer consume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedTheme {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    // UI backgrounds
    pub bg: String,
    pub bg_dark: String,
    pub bg_highlight: String,
    pub bg_surface: String,
    pub border: String,
    // UI foregrounds
    pub fg: String,
    pub fg_muted: String,
    pub fg_comment: String,
    pub accent: String,
    pub selection: String,
    pub cursor: String,
    // Raw palette hues (for icons, git badges, status bar accents)
    pub red: String,
    pub orange: String,
    pub yellow: String,
    pub green: String,
    pub cyan: String,
    pub blue: String,
    pub magenta: String,
    // Git indicators
    pub git_added: String,
    pub git_modified: String,
    pub git_deleted: String,
    pub git_renamed: String,
    pub git_conflict: String,
    pub git_ignored: String,
    // Syntax (semantic names)
    pub syntax_keyword: String,
    pub syntax_function: String,
    pub syntax_type: String,
    pub syntax_string: String,
    pub syntax_number: String,
    pub syntax_constant: String,
    pub syntax_comment: String,
    pub syntax_operator: String,
    pub syntax_tag: String,
    pub syntax_attribute: String,
    pub syntax_variable: String,
    pub syntax_delimiter: String,
    pub syntax_escape: String,
    pub syntax_regexp: String,
    pub syntax_link: String,
    // Terminal
    pub terminal_fg: String,
    pub terminal_bg: String,
    pub terminal_palette: [String; 16],
    /// `"flat"` or `"card"`: see [`SemanticUI::surface_style`].
    #[serde(default = "default_surface_style")]
    pub surface_style: String,
}

fn default_surface_style() -> String {
    "flat".to_string()
}

// ---------------------------------------------------------------------------
// HSL color math
// ---------------------------------------------------------------------------

struct Hsl {
    h: f64,
    s: f64,
    l: f64,
}

fn hex_to_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if (hex.len() != 6 && hex.len() != 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

fn validate_hex_color(field: &str, value: &str) -> Result<(), String> {
    let Some(digits) = value.strip_prefix('#') else {
        return Err(format!(
            "Invalid hex color for '{field}': '{value}' (expected #RRGGBB or #RRGGBBAA)"
        ));
    };
    if (digits.len() != 6 && digits.len() != 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Invalid hex color for '{field}': '{value}' (expected #RRGGBB or #RRGGBBAA)"
        ));
    }
    Ok(())
}

fn validate_opt_hex(field: &str, value: &Option<String>) -> Result<(), String> {
    if let Some(hex) = value {
        validate_hex_color(field, hex)?;
    }
    Ok(())
}

fn with_hex_alpha(hex: &str, alpha: &str) -> String {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    if (digits.len() == 6 || digits.len() == 8) && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{}{alpha}", &digits[..6])
    } else {
        format!("{hex}{alpha}")
    }
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> Hsl {
    let r = r as f64 / 255.0;
    let g = g as f64 / 255.0;
    let b = b as f64 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;

    if (max - min).abs() < f64::EPSILON {
        return Hsl { h: 0.0, s: 0.0, l };
    }

    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let h = if (max - r).abs() < f64::EPSILON {
        let mut h = (g - b) / d;
        if g < b {
            h += 6.0;
        }
        h
    } else if (max - g).abs() < f64::EPSILON {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };

    Hsl { h: h * 60.0, s, l }
}

fn hsl_to_rgb(hsl: &Hsl) -> (u8, u8, u8) {
    if hsl.s.abs() < f64::EPSILON {
        let v = (hsl.l * 255.0).round() as u8;
        return (v, v, v);
    }

    let q = if hsl.l < 0.5 {
        hsl.l * (1.0 + hsl.s)
    } else {
        hsl.l + hsl.s - hsl.l * hsl.s
    };
    let p = 2.0 * hsl.l - q;
    let h = hsl.h / 360.0;

    let hue_to_rgb = |p: f64, q: f64, mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 1.0 / 2.0 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };

    let r = (hue_to_rgb(p, q, h + 1.0 / 3.0) * 255.0).round() as u8;
    let g = (hue_to_rgb(p, q, h) * 255.0).round() as u8;
    let b = (hue_to_rgb(p, q, h - 1.0 / 3.0) * 255.0).round() as u8;
    (r, g, b)
}

fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{:02x}{:02x}{:02x}", r, g, b)
}

/// Shift the lightness of a hex color by `delta` (range: -1.0 to 1.0).
fn shift_lightness(hex: &str, delta: f64) -> String {
    let Some((r, g, b)) = hex_to_rgb(hex) else {
        return hex.to_string();
    };
    let mut hsl = rgb_to_hsl(r, g, b);
    hsl.l = (hsl.l + delta).clamp(0.0, 1.0);
    let (r, g, b) = hsl_to_rgb(&hsl);
    rgb_to_hex(r, g, b)
}

/// Desaturate/mute a color by reducing saturation and shifting lightness toward middle.
fn mute_color(hex: &str, saturation_factor: f64, lightness_target: f64) -> String {
    let Some((r, g, b)) = hex_to_rgb(hex) else {
        return hex.to_string();
    };
    let mut hsl = rgb_to_hsl(r, g, b);
    hsl.s *= saturation_factor;
    hsl.l = hsl.l + (lightness_target - hsl.l) * 0.3;
    let (r, g, b) = hsl_to_rgb(&hsl);
    rgb_to_hex(r, g, b)
}

// ---------------------------------------------------------------------------
// Theme resolution
// ---------------------------------------------------------------------------

fn validate_theme(tf: &ThemeFile) -> Result<(), String> {
    if !tf.variant.eq_ignore_ascii_case("dark") && !tf.variant.eq_ignore_ascii_case("light") {
        return Err(format!(
            "Invalid theme variant '{}': expected \"dark\" or \"light\"",
            tf.variant
        ));
    }

    let p = &tf.palette;
    for (field, val) in [
        ("palette.bg", &p.bg),
        ("palette.fg", &p.fg),
        ("palette.accent", &p.accent),
        ("palette.red", &p.red),
        ("palette.orange", &p.orange),
        ("palette.yellow", &p.yellow),
        ("palette.green", &p.green),
        ("palette.cyan", &p.cyan),
        ("palette.blue", &p.blue),
        ("palette.magenta", &p.magenta),
    ] {
        validate_hex_color(field, val)?;
    }
    validate_opt_hex("palette.surface", &p.surface)?;
    validate_opt_hex("palette.overlay", &p.overlay)?;
    validate_opt_hex("palette.muted", &p.muted)?;
    validate_opt_hex("palette.subtle", &p.subtle)?;

    let u = &tf.ui;
    for (field, val) in [
        ("ui.bg_dark", &u.bg_dark),
        ("ui.bg_highlight", &u.bg_highlight),
        ("ui.bg_surface", &u.bg_surface),
        ("ui.border", &u.border),
        ("ui.fg_muted", &u.fg_muted),
        ("ui.fg_comment", &u.fg_comment),
        ("ui.selection", &u.selection),
        ("ui.cursor", &u.cursor),
        ("ui.git_added", &u.git_added),
        ("ui.git_modified", &u.git_modified),
        ("ui.git_deleted", &u.git_deleted),
        ("ui.git_renamed", &u.git_renamed),
        ("ui.git_conflict", &u.git_conflict),
        ("ui.git_ignored", &u.git_ignored),
    ] {
        validate_opt_hex(field, val)?;
    }

    let s = &tf.syntax;
    for (field, val) in [
        ("syntax.keyword", &s.keyword),
        ("syntax.function", &s.function),
        ("syntax.type", &s.r#type),
        ("syntax.string", &s.string),
        ("syntax.number", &s.number),
        ("syntax.constant", &s.constant),
        ("syntax.comment", &s.comment),
        ("syntax.operator", &s.operator),
        ("syntax.tag", &s.tag),
        ("syntax.attribute", &s.attribute),
        ("syntax.variable", &s.variable),
        ("syntax.delimiter", &s.delimiter),
        ("syntax.escape", &s.escape),
        ("syntax.regexp", &s.regexp),
        ("syntax.link", &s.link),
    ] {
        validate_opt_hex(field, val)?;
    }

    if let Some(ref tp) = tf.terminal {
        for (field, val) in [
            ("terminal.black", &tp.black),
            ("terminal.red", &tp.red),
            ("terminal.green", &tp.green),
            ("terminal.yellow", &tp.yellow),
            ("terminal.blue", &tp.blue),
            ("terminal.magenta", &tp.magenta),
            ("terminal.cyan", &tp.cyan),
            ("terminal.white", &tp.white),
            ("terminal.bright_black", &tp.bright_black),
            ("terminal.bright_red", &tp.bright_red),
            ("terminal.bright_green", &tp.bright_green),
            ("terminal.bright_yellow", &tp.bright_yellow),
            ("terminal.bright_blue", &tp.bright_blue),
            ("terminal.bright_magenta", &tp.bright_magenta),
            ("terminal.bright_cyan", &tp.bright_cyan),
            ("terminal.bright_white", &tp.bright_white),
        ] {
            validate_hex_color(field, val)?;
        }
    }

    Ok(())
}

/// Parse a TOML theme string into a `ThemeFile` and validate its variant and hex colors.
pub fn parse_theme(toml_str: &str) -> Result<ThemeFile, String> {
    let tf: ThemeFile =
        toml::from_str(toml_str).map_err(|e| format!("Failed to parse theme TOML: {e}"))?;
    validate_theme(&tf)?;
    Ok(tf)
}

/// Resolve a parsed `ThemeFile` into a fully-populated `ResolvedTheme`.
/// Fills in all defaults and derived values from the palette.
/// The `id` parameter is the lookup key (e.g. `"rose-pine"`, not the display
/// name `"Rosé Pine"`). It is stored so consumers can look up related
/// resources (like the Monaco theme) without a display-name → ID mapping.
pub fn resolve_theme(id: &str, tf: &ThemeFile) -> ResolvedTheme {
    let p = &tf.palette;
    let is_light = tf.variant.eq_ignore_ascii_case("light");

    // Derive background layers
    let bg_surface = tf
        .ui
        .bg_surface
        .clone()
        .or_else(|| p.surface.clone())
        .unwrap_or_else(|| {
            if is_light {
                shift_lightness(&p.bg, 0.08)
            } else {
                shift_lightness(&p.bg, -0.10)
            }
        });
    let bg_dark = tf.ui.bg_dark.clone().unwrap_or_else(|| {
        if is_light {
            shift_lightness(&p.bg, 0.04)
        } else {
            shift_lightness(&p.bg, -0.05)
        }
    });
    let bg_highlight = tf.ui.bg_highlight.clone().unwrap_or_else(|| {
        if is_light {
            shift_lightness(&p.bg, -0.05)
        } else {
            shift_lightness(&p.bg, 0.08)
        }
    });
    let border = tf
        .ui
        .border
        .clone()
        .or_else(|| p.overlay.clone())
        .unwrap_or_else(|| {
            if is_light {
                shift_lightness(&p.bg, -0.08)
            } else {
                shift_lightness(&p.bg, 0.04)
            }
        });

    // Derive foreground shades
    let fg_muted = tf
        .ui
        .fg_muted
        .clone()
        .or_else(|| p.muted.clone())
        .unwrap_or_else(|| mute_color(&p.fg, 0.6, 0.55));
    let fg_comment = tf
        .ui
        .fg_comment
        .clone()
        .or_else(|| p.subtle.clone())
        .unwrap_or_else(|| {
            let target = if is_light { 0.60 } else { 0.40 };
            mute_color(&p.fg, 0.4, target)
        });

    // Selection & cursor
    let selection = tf
        .ui
        .selection
        .clone()
        .unwrap_or_else(|| with_hex_alpha(&p.accent, "40"));
    let cursor = tf.ui.cursor.clone().unwrap_or_else(|| p.accent.clone());

    // Git indicators
    let git_added = tf.ui.git_added.clone().unwrap_or_else(|| p.green.clone());
    let git_modified = tf
        .ui
        .git_modified
        .clone()
        .unwrap_or_else(|| p.yellow.clone());
    let git_deleted = tf.ui.git_deleted.clone().unwrap_or_else(|| p.red.clone());
    let git_renamed = tf.ui.git_renamed.clone().unwrap_or_else(|| p.blue.clone());
    let git_conflict = tf
        .ui
        .git_conflict
        .clone()
        .unwrap_or_else(|| p.orange.clone());
    let git_ignored = tf
        .ui
        .git_ignored
        .clone()
        .unwrap_or_else(|| fg_muted.clone());

    // Syntax colors
    let syntax_keyword = tf
        .syntax
        .keyword
        .clone()
        .unwrap_or_else(|| p.magenta.clone());
    let syntax_function = tf.syntax.function.clone().unwrap_or_else(|| p.blue.clone());
    let syntax_type = tf.syntax.r#type.clone().unwrap_or_else(|| p.yellow.clone());
    let syntax_string = tf.syntax.string.clone().unwrap_or_else(|| p.green.clone());
    let syntax_number = tf.syntax.number.clone().unwrap_or_else(|| p.orange.clone());
    let syntax_constant = tf
        .syntax
        .constant
        .clone()
        .unwrap_or_else(|| p.orange.clone());
    let syntax_comment = tf
        .syntax
        .comment
        .clone()
        .unwrap_or_else(|| fg_comment.clone());
    let syntax_operator = tf.syntax.operator.clone().unwrap_or_else(|| p.cyan.clone());
    let syntax_tag = tf.syntax.tag.clone().unwrap_or_else(|| p.red.clone());
    let syntax_attribute = tf
        .syntax
        .attribute
        .clone()
        .unwrap_or_else(|| p.yellow.clone());
    let syntax_variable = tf.syntax.variable.clone().unwrap_or_else(|| p.fg.clone());
    let syntax_delimiter = tf
        .syntax
        .delimiter
        .clone()
        .unwrap_or_else(|| fg_muted.clone());
    let syntax_escape = tf.syntax.escape.clone().unwrap_or_else(|| p.orange.clone());
    let syntax_regexp = tf.syntax.regexp.clone().unwrap_or_else(|| p.red.clone());
    let syntax_link = tf.syntax.link.clone().unwrap_or_else(|| p.blue.clone());

    // Terminal palette
    let (terminal_fg, terminal_bg, terminal_palette) = if let Some(ref tp) = tf.terminal {
        (
            p.fg.clone(),
            p.bg.clone(),
            [
                tp.black.clone(),
                tp.red.clone(),
                tp.green.clone(),
                tp.yellow.clone(),
                tp.blue.clone(),
                tp.magenta.clone(),
                tp.cyan.clone(),
                tp.white.clone(),
                tp.bright_black.clone(),
                tp.bright_red.clone(),
                tp.bright_green.clone(),
                tp.bright_yellow.clone(),
                tp.bright_blue.clone(),
                tp.bright_magenta.clone(),
                tp.bright_cyan.clone(),
                tp.bright_white.clone(),
            ],
        )
    } else if is_light {
        // Derive light-theme terminal palette: ANSI black is dark ink,
        // white/bright_white stay light, and bright accents deepen slightly.
        (
            p.fg.clone(),
            p.bg.clone(),
            [
                p.fg.clone(),
                p.red.clone(),
                p.green.clone(),
                p.yellow.clone(),
                p.blue.clone(),
                p.magenta.clone(),
                p.cyan.clone(),
                shift_lightness(&p.bg, -0.10),
                fg_muted.clone(),
                shift_lightness(&p.red, -0.05),
                shift_lightness(&p.green, -0.05),
                shift_lightness(&p.yellow, -0.05),
                shift_lightness(&p.blue, -0.05),
                shift_lightness(&p.magenta, -0.05),
                shift_lightness(&p.cyan, -0.05),
                shift_lightness(&p.bg, 0.04),
            ],
        )
    } else {
        // Derive dark-theme terminal palette from theme palette
        (
            p.fg.clone(),
            p.bg.clone(),
            [
                shift_lightness(&p.bg, 0.10),
                p.red.clone(),
                p.green.clone(),
                p.yellow.clone(),
                p.blue.clone(),
                p.magenta.clone(),
                p.cyan.clone(),
                fg_muted.clone(),
                fg_comment.clone(),
                shift_lightness(&p.red, 0.06),
                shift_lightness(&p.green, 0.06),
                shift_lightness(&p.yellow, 0.06),
                shift_lightness(&p.blue, 0.06),
                shift_lightness(&p.magenta, 0.06),
                shift_lightness(&p.cyan, 0.06),
                p.fg.clone(),
            ],
        )
    };

    ResolvedTheme {
        id: id.to_string(),
        name: tf.name.clone(),
        is_light,
        bg: p.bg.clone(),
        bg_dark,
        bg_highlight,
        bg_surface,
        border,
        fg: p.fg.clone(),
        fg_muted,
        fg_comment,
        accent: p.accent.clone(),
        selection,
        cursor,
        red: p.red.clone(),
        orange: p.orange.clone(),
        yellow: p.yellow.clone(),
        green: p.green.clone(),
        cyan: p.cyan.clone(),
        blue: p.blue.clone(),
        magenta: p.magenta.clone(),
        git_added,
        git_modified,
        git_deleted,
        git_renamed,
        git_conflict,
        git_ignored,
        syntax_keyword,
        syntax_function,
        syntax_type,
        syntax_string,
        syntax_number,
        syntax_constant,
        syntax_comment,
        syntax_operator,
        syntax_tag,
        syntax_attribute,
        syntax_variable,
        syntax_delimiter,
        syntax_escape,
        syntax_regexp,
        syntax_link,
        terminal_fg,
        terminal_bg,
        terminal_palette,
        surface_style: tf
            .ui
            .surface_style
            .clone()
            .filter(|s| s == "card" || s == "flat")
            .unwrap_or_else(default_surface_style),
    }
}

// ---------------------------------------------------------------------------
// Built-in themes
// ---------------------------------------------------------------------------

const BUILTIN_THEMES: &[(&str, &str)] = &[
    // Dark themes
    (
        "kanagawa",
        include_str!("../../../resources/themes/kanagawa.toml"),
    ),
    (
        "kanagawa-dragon",
        include_str!("../../../resources/themes/kanagawa-dragon.toml"),
    ),
    (
        "rose-pine",
        include_str!("../../../resources/themes/rose-pine.toml"),
    ),
    (
        "rose-pine-moon",
        include_str!("../../../resources/themes/rose-pine-moon.toml"),
    ),
    ("nord", include_str!("../../../resources/themes/nord.toml")),
    (
        "gruvbox",
        include_str!("../../../resources/themes/gruvbox.toml"),
    ),
    (
        "tokyo-night",
        include_str!("../../../resources/themes/tokyo-night.toml"),
    ),
    (
        "tokyo-night-storm",
        include_str!("../../../resources/themes/tokyo-night-storm.toml"),
    ),
    (
        "tokyo-night-moon",
        include_str!("../../../resources/themes/tokyo-night-moon.toml"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../../../resources/themes/catppuccin-mocha.toml"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("../../../resources/themes/catppuccin-macchiato.toml"),
    ),
    (
        "catppuccin-frappe",
        include_str!("../../../resources/themes/catppuccin-frappe.toml"),
    ),
    (
        "dracula",
        include_str!("../../../resources/themes/dracula.toml"),
    ),
    (
        "solarized-dark",
        include_str!("../../../resources/themes/solarized-dark.toml"),
    ),
    (
        "one-dark",
        include_str!("../../../resources/themes/one-dark.toml"),
    ),
    (
        "ayu-dark",
        include_str!("../../../resources/themes/ayu-dark.toml"),
    ),
    (
        "ayu-mirage",
        include_str!("../../../resources/themes/ayu-mirage.toml"),
    ),
    (
        "everforest-dark",
        include_str!("../../../resources/themes/everforest-dark.toml"),
    ),
    (
        "github-dark",
        include_str!("../../../resources/themes/github-dark.toml"),
    ),
    (
        "github-dark-dimmed",
        include_str!("../../../resources/themes/github-dark-dimmed.toml"),
    ),
    (
        "monokai-pro",
        include_str!("../../../resources/themes/monokai-pro.toml"),
    ),
    (
        "palenight",
        include_str!("../../../resources/themes/palenight.toml"),
    ),
    (
        "harbor-dark",
        include_str!("../../../resources/themes/harbor-dark.toml"),
    ),
    (
        "flexoki-dark",
        include_str!("../../../resources/themes/flexoki-dark.toml"),
    ),
    (
        "modus-vivendi",
        include_str!("../../../resources/themes/modus-vivendi.toml"),
    ),
    (
        "vesper",
        include_str!("../../../resources/themes/vesper.toml"),
    ),
    // Light themes
    (
        "harbor",
        include_str!("../../../resources/themes/harbor.toml"),
    ),
    (
        "kanagawa-lotus",
        include_str!("../../../resources/themes/kanagawa-lotus.toml"),
    ),
    (
        "rose-pine-dawn",
        include_str!("../../../resources/themes/rose-pine-dawn.toml"),
    ),
    (
        "gruvbox-light",
        include_str!("../../../resources/themes/gruvbox-light.toml"),
    ),
    (
        "tokyo-night-day",
        include_str!("../../../resources/themes/tokyo-night-day.toml"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../../resources/themes/catppuccin-latte.toml"),
    ),
    (
        "solarized-light",
        include_str!("../../../resources/themes/solarized-light.toml"),
    ),
    (
        "one-light",
        include_str!("../../../resources/themes/one-light.toml"),
    ),
    (
        "ayu-light",
        include_str!("../../../resources/themes/ayu-light.toml"),
    ),
    (
        "everforest-light",
        include_str!("../../../resources/themes/everforest-light.toml"),
    ),
    (
        "github-light",
        include_str!("../../../resources/themes/github-light.toml"),
    ),
    (
        "flexoki-light",
        include_str!("../../../resources/themes/flexoki-light.toml"),
    ),
    (
        "modus-operandi",
        include_str!("../../../resources/themes/modus-operandi.toml"),
    ),
];

/// Return the list of built-in theme IDs in display order.
pub fn builtin_theme_names() -> Vec<&'static str> {
    BUILTIN_THEMES.iter().map(|(id, _)| *id).collect()
}

/// Load and resolve a built-in theme by ID.
pub fn builtin_theme(name: &str) -> Option<ResolvedTheme> {
    let normalized = normalize_theme_id(name);
    BUILTIN_THEMES
        .iter()
        .find(|(id, _)| *id == normalized)
        .and_then(|(id, toml_str)| {
            parse_theme(toml_str)
                .map_err(|e| log::warn!("Failed to parse built-in theme '{name}': {e}"))
                .ok()
                .map(|tf| (id, tf))
        })
        .map(|(id, tf)| resolve_theme(id, &tf))
}

/// Discover user themes from `dir`, normalizing each filename stem to a
/// canonical lowercase theme ID and deduplicating case collisions.
fn discover_user_themes_in(dir: &Path) -> Vec<(String, PathBuf)> {
    if !dir.is_dir() {
        return vec![];
    }

    let mut entries_raw: Vec<(String, bool, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let normalized = normalize_theme_id(stem);
                    let is_exact = stem == normalized;
                    entries_raw.push((normalized, !is_exact, path));
                }
            }
        }
    }
    // Sort by normalized ID, preferring an exact lowercase filename match over
    // mixed-case duplicates on case-sensitive filesystems.
    entries_raw.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut themes = Vec::with_capacity(entries_raw.len());
    for (id, _, path) in entries_raw {
        if !themes.iter().any(|(existing, _)| *existing == id) {
            themes.push((id, path));
        }
    }
    themes
}

/// Discover user themes from the platform config directory.
///
/// Returns `(theme_id, file_path)` pairs. The theme ID is the normalized
/// lowercase filename stem.
pub fn discover_user_themes() -> Vec<(String, PathBuf)> {
    match user_themes_dir() {
        Some(d) => discover_user_themes_in(&d),
        None => vec![],
    }
}

/// Load a user theme from a file path.
/// The theme ID is derived from the normalized lowercase filename stem
/// (e.g. `Campfire.toml` → `"campfire"`).
pub fn load_user_theme(path: &Path) -> Result<ResolvedTheme, String> {
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(normalize_theme_id)
        .unwrap_or_else(|| "custom".to_string());
    let contents =
        std::fs::read_to_string(path).map_err(|e| format!("Failed to read theme file: {e}"))?;
    let tf = parse_theme(&contents)?;
    Ok(resolve_theme(&id, &tf))
}

fn available_themes_in(dir: Option<&Path>) -> Vec<String> {
    let mut names: Vec<String> = builtin_theme_names()
        .into_iter()
        .map(String::from)
        .collect();

    if let Some(dir) = dir {
        for (id, _) in discover_user_themes_in(dir) {
            if !names.contains(&id) {
                names.push(id);
            }
        }
    }
    names
}

/// Return all available theme names: built-in first, then user themes.
pub fn available_themes() -> Vec<String> {
    available_themes_in(user_themes_dir().as_deref())
}

fn get_theme_in(name: &str, dir: Option<&Path>) -> ResolvedTheme {
    let normalized = normalize_theme_id(name);

    // Check user themes first
    if let Some(dir) = dir {
        for (id, path) in discover_user_themes_in(dir) {
            if id == normalized {
                match load_user_theme(&path) {
                    Ok(theme) => return theme,
                    Err(e) => {
                        log::warn!("Failed to load user theme '{id}': {e}");
                        break;
                    }
                }
            }
        }
    }

    // Built-in themes
    if let Some(theme) = builtin_theme(&normalized) {
        return theme;
    }

    // Fallback
    builtin_theme("nord").expect("Nord theme must always be available")
}

/// Resolve a theme by name. Checks user themes first (allows overrides),
/// then built-in themes, then falls back to Nord.
pub fn get_theme(name: &str) -> ResolvedTheme {
    get_theme_in(name, user_themes_dir().as_deref())
}

fn load_problem_in(name: &str, dir: Option<&Path>) -> Option<(PathBuf, String)> {
    let dir = dir?;
    let normalized = normalize_theme_id(name);
    let (_, path) = discover_user_themes_in(dir)
        .into_iter()
        .find(|(id, _)| *id == normalized)?;
    let message = load_user_theme(&path).err()?;
    Some((path, message))
}

/// The user theme file for `name` and why it couldn't be used, when one
/// exists and doesn't load (the theme then falls back to a built-in one),
/// as the Swift `ThemeStore.loadProblem`.
pub fn load_problem(name: &str) -> Option<(PathBuf, String)> {
    load_problem_in(name, user_themes_dir().as_deref())
}

fn builtin_display_names() -> &'static HashMap<&'static str, String> {
    static NAMES: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        BUILTIN_THEMES
            .iter()
            .filter_map(|(id, toml_str)| parse_theme(toml_str).ok().map(|tf| (*id, tf.name)))
            .collect()
    })
}

fn theme_display_name_in(id: &str, dir: Option<&Path>) -> String {
    let normalized = normalize_theme_id(id);

    // Check user themes first so user overrides and custom themes keep their TOML `name`.
    if let Some(dir) = dir {
        if let Some((_, path)) = discover_user_themes_in(dir)
            .into_iter()
            .find(|(uid, _)| *uid == normalized)
        {
            if let Ok(theme) = load_user_theme(&path) {
                if !theme.name.trim().is_empty() {
                    return theme.name;
                }
            }
        }
    }

    // Built-in theme name from the TOML definition.
    if let Some(name) = builtin_display_names().get(normalized.as_str()) {
        return name.clone();
    }

    // Fallback: title-case kebab/snake segments.
    id.split(['-', '_'])
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(c) => {
                    let upper: String = c.to_uppercase().collect();
                    format!("{upper}{}", chars.as_str())
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Convert a theme ID like `"tokyo-night-storm"` to its display name, reading
/// from the user or built-in TOML `name` field when available.
pub fn theme_display_name(id: &str) -> String {
    theme_display_name_in(id, user_themes_dir().as_deref())
}

/// Serialize a `ResolvedTheme` to JSON.
pub fn theme_to_json(theme: &ResolvedTheme) -> String {
    serde_json::to_string(theme).unwrap_or_else(|_| "{}".to_string())
}

/// Deserialize a `ResolvedTheme` from JSON.
pub fn theme_from_json(json: &str) -> Result<ResolvedTheme, String> {
    serde_json::from_str(json).map_err(|e| format!("Failed to parse theme JSON: {e}"))
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// Normalize theme name variants (underscore, no-separator) to canonical kebab-case ID.
pub fn normalize_theme_id(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    // Handle common alternative formats: underscores, no separators
    match lower.as_str() {
        "kanagawa_wave" | "kanagawa-wave" | "kanagawawave" => "kanagawa".to_string(),
        "kanagawa_dragon" | "kanagawadragon" => "kanagawa-dragon".to_string(),
        "kanagawa_lotus" | "kanagawalotus" => "kanagawa-lotus".to_string(),
        "rose_pine" | "rosepine" => "rose-pine".to_string(),
        "rose_pine_moon" | "rosepinemoon" => "rose-pine-moon".to_string(),
        "rose_pine_dawn" | "rosepinedawn" => "rose-pine-dawn".to_string(),
        "gruvbox_dark" | "gruvbox-dark" | "gruvboxdark" => "gruvbox".to_string(),
        "gruvbox_light" | "gruvboxlight" => "gruvbox-light".to_string(),
        "tokyo_night" | "tokyonight" => "tokyo-night".to_string(),
        "tokyo_night_storm" | "tokyonightstorm" | "tokyo-night-storm" => {
            "tokyo-night-storm".to_string()
        }
        "tokyo_night_moon" | "tokyonightmoon" => "tokyo-night-moon".to_string(),
        "tokyo_night_day" | "tokyonightday" => "tokyo-night-day".to_string(),
        "catppuccin_mocha" | "catppuccinmocha" => "catppuccin-mocha".to_string(),
        "catppuccin_macchiato" | "catppuccinmacchiato" => "catppuccin-macchiato".to_string(),
        "catppuccin_frappe" | "catppuccinfrappe" | "catppuccin-frappé" | "catppuccin_frappé" => {
            "catppuccin-frappe".to_string()
        }
        "catppuccin_latte" | "catppuccinlatte" => "catppuccin-latte".to_string(),
        "solarized_dark" | "solarizeddark" => "solarized-dark".to_string(),
        "solarized_light" | "solarizedlight" => "solarized-light".to_string(),
        "one_dark" | "onedark" => "one-dark".to_string(),
        "one_light" | "onelight" => "one-light".to_string(),
        "ayu_dark" | "ayudark" => "ayu-dark".to_string(),
        "ayu_mirage" | "ayumirage" => "ayu-mirage".to_string(),
        "ayu_light" | "ayulight" => "ayu-light".to_string(),
        "everforest_dark" | "everforestdark" => "everforest-dark".to_string(),
        "everforest_light" | "everforestlight" => "everforest-light".to_string(),
        "github_dark" | "githubdark" => "github-dark".to_string(),
        "github_dark_dimmed" | "githubdarkdimmed" => "github-dark-dimmed".to_string(),
        "github_light" | "githublight" => "github-light".to_string(),
        "monokai_pro" | "monokaipro" => "monokai-pro".to_string(),
        "harbor_dark" | "harbordark" => "harbor-dark".to_string(),
        "flexoki_dark" | "flexokidark" => "flexoki-dark".to_string(),
        "flexoki_light" | "flexokilight" => "flexoki-light".to_string(),
        "modus_vivendi" | "modusvivendi" => "modus-vivendi".to_string(),
        "modus_operandi" | "modusoperandi" => "modus-operandi".to_string(),
        other => other.to_string(),
    }
}

/// The platform folder where user `.toml` themes live
/// (`~/Library/Application Support/impulse/themes` on macOS,
/// `$XDG_CONFIG_HOME/impulse/themes` or `~/.config/impulse/themes` on Linux).
pub fn user_themes_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir().map(|h| h.join("Library/Application Support/impulse/themes"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::config_dir().map(|c| c.join("impulse/themes"))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
