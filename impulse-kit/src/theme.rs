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
        include_str!("../resources/themes/kanagawa.toml"),
    ),
    (
        "kanagawa-dragon",
        include_str!("../resources/themes/kanagawa-dragon.toml"),
    ),
    (
        "rose-pine",
        include_str!("../resources/themes/rose-pine.toml"),
    ),
    (
        "rose-pine-moon",
        include_str!("../resources/themes/rose-pine-moon.toml"),
    ),
    ("nord", include_str!("../resources/themes/nord.toml")),
    ("gruvbox", include_str!("../resources/themes/gruvbox.toml")),
    (
        "tokyo-night",
        include_str!("../resources/themes/tokyo-night.toml"),
    ),
    (
        "tokyo-night-storm",
        include_str!("../resources/themes/tokyo-night-storm.toml"),
    ),
    (
        "tokyo-night-moon",
        include_str!("../resources/themes/tokyo-night-moon.toml"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../resources/themes/catppuccin-mocha.toml"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("../resources/themes/catppuccin-macchiato.toml"),
    ),
    (
        "catppuccin-frappe",
        include_str!("../resources/themes/catppuccin-frappe.toml"),
    ),
    ("dracula", include_str!("../resources/themes/dracula.toml")),
    (
        "solarized-dark",
        include_str!("../resources/themes/solarized-dark.toml"),
    ),
    (
        "one-dark",
        include_str!("../resources/themes/one-dark.toml"),
    ),
    (
        "ayu-dark",
        include_str!("../resources/themes/ayu-dark.toml"),
    ),
    (
        "ayu-mirage",
        include_str!("../resources/themes/ayu-mirage.toml"),
    ),
    (
        "everforest-dark",
        include_str!("../resources/themes/everforest-dark.toml"),
    ),
    (
        "github-dark",
        include_str!("../resources/themes/github-dark.toml"),
    ),
    (
        "github-dark-dimmed",
        include_str!("../resources/themes/github-dark-dimmed.toml"),
    ),
    (
        "monokai-pro",
        include_str!("../resources/themes/monokai-pro.toml"),
    ),
    (
        "palenight",
        include_str!("../resources/themes/palenight.toml"),
    ),
    (
        "harbor-dark",
        include_str!("../resources/themes/harbor-dark.toml"),
    ),
    (
        "flexoki-dark",
        include_str!("../resources/themes/flexoki-dark.toml"),
    ),
    (
        "modus-vivendi",
        include_str!("../resources/themes/modus-vivendi.toml"),
    ),
    ("vesper", include_str!("../resources/themes/vesper.toml")),
    // Light themes
    ("harbor", include_str!("../resources/themes/harbor.toml")),
    (
        "kanagawa-lotus",
        include_str!("../resources/themes/kanagawa-lotus.toml"),
    ),
    (
        "rose-pine-dawn",
        include_str!("../resources/themes/rose-pine-dawn.toml"),
    ),
    (
        "gruvbox-light",
        include_str!("../resources/themes/gruvbox-light.toml"),
    ),
    (
        "tokyo-night-day",
        include_str!("../resources/themes/tokyo-night-day.toml"),
    ),
    (
        "catppuccin-latte",
        include_str!("../resources/themes/catppuccin-latte.toml"),
    ),
    (
        "solarized-light",
        include_str!("../resources/themes/solarized-light.toml"),
    ),
    (
        "one-light",
        include_str!("../resources/themes/one-light.toml"),
    ),
    (
        "ayu-light",
        include_str!("../resources/themes/ayu-light.toml"),
    ),
    (
        "everforest-light",
        include_str!("../resources/themes/everforest-light.toml"),
    ),
    (
        "github-light",
        include_str!("../resources/themes/github-light.toml"),
    ),
    (
        "flexoki-light",
        include_str!("../resources/themes/flexoki-light.toml"),
    ),
    (
        "modus-operandi",
        include_str!("../resources/themes/modus-operandi.toml"),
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
mod tests {
    use super::*;

    #[test]
    fn all_builtin_themes_parse_and_resolve() {
        for (id, toml_str) in BUILTIN_THEMES {
            let tf = parse_theme(toml_str)
                .unwrap_or_else(|e| panic!("Failed to parse built-in theme '{id}': {e}"));
            let resolved = resolve_theme(id, &tf);
            assert_eq!(resolved.id, *id, "Theme '{id}' has wrong id");
            assert!(!resolved.bg.is_empty(), "Theme '{id}' has empty bg");
            assert!(!resolved.fg.is_empty(), "Theme '{id}' has empty fg");
            assert_eq!(
                resolved.terminal_palette.len(),
                16,
                "Theme '{id}' terminal palette wrong length"
            );
        }
    }

    #[test]
    fn builtin_theme_lookup() {
        let theme = builtin_theme("nord").expect("Nord should exist");
        assert_eq!(theme.name, "Nord");
        assert!(!theme.is_light);
    }

    #[test]
    fn normalized_id_lookup() {
        assert_eq!(normalize_theme_id("tokyo_night"), "tokyo-night");
        assert_eq!(normalize_theme_id("tokyonight"), "tokyo-night");
        assert_eq!(normalize_theme_id("catppuccin_mocha"), "catppuccin-mocha");
        assert_eq!(normalize_theme_id("Nord"), "nord");
    }

    #[test]
    fn get_theme_fallback() {
        let theme = get_theme("nonexistent-theme-xyz");
        assert_eq!(theme.name, "Nord", "Should fall back to Nord");
    }

    #[test]
    fn json_roundtrip() {
        let theme = get_theme("kanagawa");
        let json = theme_to_json(&theme);
        let roundtripped = theme_from_json(&json).expect("JSON roundtrip should succeed");
        assert_eq!(theme.name, roundtripped.name);
        assert_eq!(theme.bg, roundtripped.bg);
        assert_eq!(theme.syntax_keyword, roundtripped.syntax_keyword);
        assert_eq!(theme.terminal_palette, roundtripped.terminal_palette);
    }

    #[test]
    fn light_theme_detection() {
        let theme = get_theme("solarized-light");
        assert!(theme.is_light);
        let theme = get_theme("catppuccin-latte");
        assert!(theme.is_light);
        let theme = get_theme("github-light");
        assert!(theme.is_light);
        let theme = get_theme("harbor");
        assert!(theme.is_light);
    }

    #[test]
    fn harbor_values_match() {
        let theme = get_theme("harbor");
        assert_eq!(theme.name, "Harbor");
        assert_eq!(theme.bg, "#f8fafd");
        assert_eq!(theme.bg_dark, "#d2d8de");
        // Copper accent deepened from #af5a21 so it clears WCAG AA (>=4.5:1) as
        // text on the slate canvas (bg_dark), not just the cream card.
        assert_eq!(theme.accent, "#924b1c");
        assert_eq!(theme.surface_style, "card");
        assert_eq!(get_theme("harbor-dark").surface_style, "card");
        // Non-Harbor themes stay flat
        assert_eq!(get_theme("nord").surface_style, "flat");
    }

    #[test]
    fn surface_style_default_and_json_compat() {
        // Older serialized themes have no surface_style key: must default to flat.
        let theme = get_theme("kanagawa");
        let mut json: serde_json::Value = serde_json::from_str(&theme_to_json(&theme)).unwrap();
        json.as_object_mut().unwrap().remove("surface_style");
        let parsed = theme_from_json(&json.to_string()).expect("should parse without key");
        assert_eq!(parsed.surface_style, "flat");
    }

    #[test]
    fn dark_theme_detection() {
        let theme = get_theme("nord");
        assert!(!theme.is_light);
        let theme = get_theme("dracula");
        assert!(!theme.is_light);
    }

    #[test]
    fn kanagawa_values_match() {
        let theme = get_theme("kanagawa");
        assert_eq!(theme.bg, "#1a1a23");
        assert_eq!(theme.fg, "#dcd7ba");
        assert_eq!(theme.accent, "#56c8b0");
        assert_eq!(theme.syntax_keyword, "#b07fd8");
        assert_eq!(theme.syntax_function, "#6ea0e8");
        assert_eq!(theme.syntax_string, "#7ec850");
        assert_eq!(theme.bg_dark, "#111116");
        assert_eq!(theme.bg_surface, "#0c0c10");
        assert_eq!(theme.border, "#343446");
    }

    #[test]
    fn available_themes_includes_all_builtins() {
        let themes = available_themes();
        assert!(themes.len() >= 39);
        assert!(themes.contains(&"kanagawa".to_string()));
        assert!(themes.contains(&"nord".to_string()));
        assert!(themes.contains(&"github-light".to_string()));
        assert!(themes.contains(&"harbor-dark".to_string()));
        assert!(themes.contains(&"flexoki-light".to_string()));
        assert!(themes.contains(&"modus-operandi".to_string()));
        assert!(themes.contains(&"vesper".to_string()));
    }

    #[test]
    fn display_names() {
        assert_eq!(theme_display_name("tokyo-night-storm"), "Tokyo Night Storm");
        assert_eq!(theme_display_name("rose-pine"), "Rosé Pine");
        assert_eq!(theme_display_name("rose-pine-dawn"), "Rosé Pine Dawn");
        assert_eq!(theme_display_name("rose-pine-moon"), "Rosé Pine Moon");
        assert_eq!(theme_display_name("catppuccin-frappe"), "Catppuccin Frappé");
        assert_eq!(theme_display_name("github-dark"), "GitHub Dark");
        assert_eq!(
            theme_display_name("github-dark-dimmed"),
            "GitHub Dark Dimmed"
        );
        assert_eq!(theme_display_name("nord"), "Nord");
        assert_eq!(theme_display_name("unknown-custom"), "Unknown Custom");
    }

    #[test]
    fn user_theme_mixed_case_filename_normalizes_and_deduplicates() {
        let dir = tempfile::tempdir().unwrap();
        let campfire_toml = r##"
            name = "Campfire Glow"
            variant = "dark"

            [palette]
            bg = "#1f1d1a"
            fg = "#e8dfd0"
            accent = "#e0a458"
            red = "#e06c5b"
            orange = "#e0915b"
            yellow = "#e0c25b"
            green = "#9cc27a"
            cyan = "#6cc2b8"
            blue = "#7aa6d6"
            magenta = "#c58fc4"
        "##;
        let nord_override_toml = r##"
            name = "Nord Custom"
            variant = "dark"

            [palette]
            bg = "#1e2430"
            fg = "#eceff4"
            accent = "#88c0d0"
            red = "#e38992"
            orange = "#dc9a85"
            yellow = "#ebcb8b"
            green = "#a3be8c"
            cyan = "#88c0d0"
            blue = "#8cb0d4"
            magenta = "#cc9ec4"
        "##;
        std::fs::write(dir.path().join("Campfire.toml"), campfire_toml).unwrap();
        std::fs::write(dir.path().join("Nord.toml"), nord_override_toml).unwrap();

        let discovered = discover_user_themes_in(dir.path());
        assert_eq!(discovered.len(), 2);
        assert_eq!(discovered[0].0, "campfire");
        assert_eq!(discovered[1].0, "nord");

        // Campfire.toml loads via lowercase or mixed-case lookup and preserves TOML name
        let campfire = get_theme_in("campfire", Some(dir.path()));
        assert_eq!(campfire.id, "campfire");
        assert_eq!(campfire.name, "Campfire Glow");
        assert_eq!(
            theme_display_name_in("campfire", Some(dir.path())),
            "Campfire Glow"
        );
        assert_eq!(
            theme_display_name_in("Campfire", Some(dir.path())),
            "Campfire Glow"
        );

        // Nord.toml overrides built-in nord without duplicating "nord" in available_themes
        let avail = available_themes_in(Some(dir.path()));
        assert_eq!(avail.iter().filter(|id| id.as_str() == "nord").count(), 1);
        assert!(avail.contains(&"campfire".to_string()));
        assert!(!avail.contains(&"Campfire".to_string()));
        let nord = get_theme_in("nord", Some(dir.path()));
        assert_eq!(nord.name, "Nord Custom");
        assert_eq!(nord.bg, "#1e2430");
    }

    #[test]
    fn invalid_hex_never_panics_and_surfaces_load_problem() {
        for bad in [
            "",
            "#",
            "#fff",
            "#12",
            "#zzzzzz",
            "#🦀🦀",
            "red",
            "#1234567",
        ] {
            assert_eq!(hex_to_rgb(bad), None, "expected None for {bad:?}");
            // shift_lightness and mute_color must also never panic on bad hex
            let _ = shift_lightness(bad, 0.1);
            let _ = mute_color(bad, 0.5, 0.5);
        }

        let dir = tempfile::tempdir().unwrap();
        let bad_toml = r##"
            name = "Broken Hex"
            variant = "dark"

            [palette]
            bg = "#🦀🦀"
            fg = "#ffffff"
            accent = "#7aa2f7"
            red = "#f7768e"
            orange = "#ff9e64"
            yellow = "#e0af68"
            green = "#9ece6a"
            cyan = "#7dcfff"
            blue = "#7aa2f7"
            magenta = "#bb9af7"
        "##;
        std::fs::write(dir.path().join("Broken.toml"), bad_toml).unwrap();
        assert!(parse_theme(bad_toml).is_err());
        let (path, msg) = load_problem_in("broken", Some(dir.path())).expect("expected problem");
        assert_eq!(path.file_name().unwrap(), "Broken.toml");
        assert!(msg.contains("palette.bg"), "unexpected error: {msg}");
    }

    #[test]
    fn invalid_variant_rejected_and_case_insensitive_accepted() {
        let make = |variant: &str| {
            format!(
                r##"
                name = "Variant Test"
                variant = "{variant}"

                [palette]
                bg = "#ffffff"
                fg = "#111111"
                accent = "#0965d3"
                red = "#cf222e"
                orange = "#bc4c00"
                yellow = "#996700"
                green = "#1a7f37"
                cyan = "#0a3069"
                blue = "#0965d3"
                magenta = "#8250df"
            "##
            )
        };
        assert!(parse_theme(&make("sepia")).is_err());
        assert!(parse_theme(&make("")).is_err());

        let light = parse_theme(&make("LIGHT")).unwrap();
        assert!(resolve_theme("v", &light).is_light);
        let dark = parse_theme(&make("Dark")).unwrap();
        assert!(!resolve_theme("v", &dark).is_light);
    }

    #[test]
    fn eight_digit_hex_alpha_strips_existing_alpha_before_appending() {
        let toml = r##"
            name = "Alpha Accent"
            variant = "dark"

            [palette]
            bg = "#1a1b26"
            fg = "#c0caf5"
            accent = "#7aa2f7ff"
            red = "#f7768e"
            orange = "#ff9e64"
            yellow = "#e0af68"
            green = "#9ece6a"
            cyan = "#7dcfff"
            blue = "#7aa2f7"
            magenta = "#bb9af7"
        "##;
        let tf = parse_theme(toml).expect("8-digit accent hex should parse");
        let resolved = resolve_theme("alpha-accent", &tf);
        assert_eq!(resolved.selection, "#7aa2f740");
    }

    #[test]
    fn light_theme_terminal_fallback_uses_dark_black_and_light_white() {
        let toml = r##"
            name = "Minimal Light"
            variant = "light"

            [palette]
            bg = "#ffffff"
            fg = "#1f2328"
            accent = "#0965d3"
            red = "#cf222e"
            orange = "#bc4c00"
            yellow = "#996700"
            green = "#1a7f37"
            cyan = "#0a3069"
            blue = "#0965d3"
            magenta = "#8250df"
        "##;
        let tf = parse_theme(toml).unwrap();
        let resolved = resolve_theme("minimal-light", &tf);
        assert!(resolved.is_light);
        // ANSI black (index 0) must be dark, not #ffffff
        assert!(
            rel_luminance(&resolved.terminal_palette[0]) < 0.1,
            "light fallback black should be dark, got {}",
            resolved.terminal_palette[0]
        );
        // ANSI white (index 7) and bright_white (index 15) must be light
        assert!(
            rel_luminance(&resolved.terminal_palette[7]) > 0.6,
            "light fallback white should be light, got {}",
            resolved.terminal_palette[7]
        );
        assert!(
            rel_luminance(&resolved.terminal_palette[15]) > 0.85,
            "light fallback bright_white should be light, got {}",
            resolved.terminal_palette[15]
        );
    }

    // -- WCAG AA contrast regression guard --------------------------------
    //
    // Every readable text tone in every built-in theme must clear WCAG 2.1 AA
    // (4.5:1) against the surfaces it actually renders on. Decorative borders
    // and the background-ish ANSI slots (black/bright-black on dark themes,
    // white/bright-white on light themes) are exempt. See
    // `examples/contrast_audit.rs` for the full report + suggester.

    fn lum_channel(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn rel_luminance(hex: &str) -> f64 {
        let (r, g, b) = hex_to_rgb(hex).expect("valid hex in contrast check");
        0.2126 * lum_channel(r as f64 / 255.0)
            + 0.7152 * lum_channel(g as f64 / 255.0)
            + 0.0722 * lum_channel(b as f64 / 255.0)
    }

    fn contrast_ratio(fg: &str, bg: &str) -> f64 {
        // fg is opaque for every checked role; ignore any alpha suffix.
        let l1 = rel_luminance(&fg[..7.min(fg.len())]);
        let l2 = rel_luminance(bg);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn all_themes_meet_wcag_aa_for_text() {
        use crate::chrome::{ChromePalette, Rgba};

        const AA: f64 = 4.5;
        let mut failures = Vec::new();
        let check = |failures: &mut Vec<String>, id: &str, label: &str, fg: &str, bg: &str| {
            let r = contrast_ratio(fg, bg);
            if r < AA {
                failures.push(format!("{id}: {label} {fg} on {bg} = {r:.2}:1"));
            }
        };
        for id in builtin_theme_names() {
            let t = builtin_theme(id).expect("builtin resolves");

            // Text hierarchy must be strictly stepped: fg > fg_muted > fg_comment.
            let c_fg = contrast_ratio(&t.fg, &t.bg);
            let c_mut = contrast_ratio(&t.fg_muted, &t.bg);
            let c_com = contrast_ratio(&t.fg_comment, &t.bg);
            if !(c_fg > c_mut && c_mut > c_com) {
                failures.push(format!(
                    "{id}: text hierarchy inverted/collapsed (fg={c_fg:.2}, muted={c_mut:.2}, comment={c_com:.2})"
                ));
            }

            // Core text and accent on every surface including bg_highlight (current line).
            for (bn, bg) in [
                ("bg", &t.bg),
                ("bg_dark", &t.bg_dark),
                ("bg_surface", &t.bg_surface),
                ("bg_highlight", &t.bg_highlight),
            ] {
                check(&mut failures, id, &format!("fg/{bn}"), &t.fg, bg);
                check(
                    &mut failures,
                    id,
                    &format!("fg_muted/{bn}"),
                    &t.fg_muted,
                    bg,
                );
                check(
                    &mut failures,
                    id,
                    &format!("fg_comment/{bn}"),
                    &t.fg_comment,
                    bg,
                );
                check(&mut failures, id, &format!("accent/{bn}"), &t.accent, bg);
            }

            // Command editor palette hues on bg and bg_dark.
            for (pn, p_hex) in [
                ("red", &t.red),
                ("orange", &t.orange),
                ("yellow", &t.yellow),
                ("green", &t.green),
                ("cyan", &t.cyan),
                ("blue", &t.blue),
                ("magenta", &t.magenta),
            ] {
                check(&mut failures, id, &format!("palette.{pn}/bg"), p_hex, &t.bg);
                check(
                    &mut failures,
                    id,
                    &format!("palette.{pn}/bg_dark"),
                    p_hex,
                    &t.bg_dark,
                );
            }

            // Git tones render as sidebar file names / badges on bg_dark.
            for (gn, g) in [
                ("git_added", &t.git_added),
                ("git_modified", &t.git_modified),
                ("git_deleted", &t.git_deleted),
                ("git_renamed", &t.git_renamed),
                ("git_conflict", &t.git_conflict),
            ] {
                check(&mut failures, id, &format!("{gn}/bg_dark"), g, &t.bg_dark);
            }

            // Syntax tokens on editor bg and bg_highlight (current line).
            for (sn, s) in [
                ("keyword", &t.syntax_keyword),
                ("function", &t.syntax_function),
                ("type", &t.syntax_type),
                ("string", &t.syntax_string),
                ("number", &t.syntax_number),
                ("constant", &t.syntax_constant),
                ("comment", &t.syntax_comment),
                ("operator", &t.syntax_operator),
                ("tag", &t.syntax_tag),
                ("attribute", &t.syntax_attribute),
                ("variable", &t.syntax_variable),
                ("delimiter", &t.syntax_delimiter),
                ("escape", &t.syntax_escape),
                ("regexp", &t.syntax_regexp),
                ("link", &t.syntax_link),
            ] {
                check(&mut failures, id, &format!("syntax.{sn}/bg"), s, &t.bg);
                check(
                    &mut failures,
                    id,
                    &format!("syntax.{sn}/bg_highlight"),
                    s,
                    &t.bg_highlight,
                );
            }

            // ChromePalette selection_strong, Review diff word-highlight blends,
            // and semantic hues on raised chrome surface.
            let chrome = ChromePalette::new(&t, false);
            let bg_rgba = Rgba::from_hex(&t.bg);
            let fg_rgba = Rgba::from_hex(&t.fg);
            let sel_strong_bg = bg_rgba.mix(chrome.accent, chrome.selection_strong.a);
            let sel_ratio = f64::from(fg_rgba.contrast_ratio(sel_strong_bg));
            if sel_ratio < AA {
                failures.push(format!("{id}: fg/selection_strong = {sel_ratio:.2}:1"));
            }

            let added_rgba = Rgba::from_hex(&t.git_added);
            let deleted_rgba = Rgba::from_hex(&t.git_deleted);
            let added_word_bg = bg_rgba
                .mix(added_rgba, if t.is_light { 0.12 } else { 0.10 })
                .mix(added_rgba, if t.is_light { 0.30 } else { 0.28 });
            let deleted_word_bg = bg_rgba
                .mix(deleted_rgba, if t.is_light { 0.12 } else { 0.11 })
                .mix(deleted_rgba, 0.30);
            let add_ratio = f64::from(fg_rgba.contrast_ratio(added_word_bg));
            if add_ratio < AA {
                failures.push(format!("{id}: fg/review_added_word = {add_ratio:.2}:1"));
            }
            let del_ratio = f64::from(fg_rgba.contrast_ratio(deleted_word_bg));
            if del_ratio < AA {
                failures.push(format!("{id}: fg/review_removed_word = {del_ratio:.2}:1"));
            }

            for (sem_name, sem_color) in [
                ("success", chrome.success),
                ("warning", chrome.warning),
                ("danger", chrome.danger),
                ("info", chrome.info),
                ("working", chrome.working),
                ("attention", chrome.attention),
                ("git_added", chrome.git_added),
                ("git_modified", chrome.git_modified),
                ("git_deleted", chrome.git_deleted),
                ("git_renamed", chrome.git_renamed),
                ("git_conflict", chrome.git_conflict),
            ] {
                let r = f64::from(sem_color.contrast_ratio(chrome.raised));
                if r < AA {
                    failures.push(format!("{id}: chrome.{sem_name}/raised = {r:.2}:1"));
                }
            }

            // ANSI palette on the terminal bg, minus the background-ish slots.
            let exempt: [usize; 2] = if t.is_light { [7, 15] } else { [0, 8] };
            for (i, c) in t.terminal_palette.iter().enumerate() {
                if exempt.contains(&i) {
                    continue;
                }
                check(&mut failures, id, &format!("term[{i}]"), c, &t.terminal_bg);
            }
            // Bright chromatic ANSI slots must differ from normal slots.
            for i in 1..=6 {
                if t.terminal_palette[i].eq_ignore_ascii_case(&t.terminal_palette[i + 8]) {
                    failures.push(format!(
                        "{id}: flat bright ANSI slot {i} == {} ({})",
                        i + 8,
                        t.terminal_palette[i]
                    ));
                }
            }
            // Bright black on dark themes and white/bright_white on light themes must stay visible.
            if !t.is_light {
                let bb = contrast_ratio(&t.terminal_palette[8], &t.terminal_bg);
                if bb < 3.0 {
                    failures.push(format!("{id}: term[8] bright_black = {bb:.2}:1 < 3.0"));
                }
            } else {
                let w = contrast_ratio(&t.terminal_palette[7], &t.terminal_bg);
                let bw = contrast_ratio(&t.terminal_palette[15], &t.terminal_bg);
                if w < 3.5 {
                    failures.push(format!("{id}: term[7] light white = {w:.2}:1 < 3.5"));
                }
                if bw < AA {
                    failures.push(format!(
                        "{id}: term[15] light bright_white = {bw:.2}:1 < 4.5"
                    ));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "WCAG AA contrast failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn hsl_roundtrip() {
        // Test that hex -> HSL -> hex roundtrip is stable
        let colors = [
            "#ff0000", "#00ff00", "#0000ff", "#1a1a23", "#ffffff", "#000000",
        ];
        for hex in colors {
            let (r, g, b) = hex_to_rgb(hex).unwrap();
            let hsl = rgb_to_hsl(r, g, b);
            let (r2, g2, b2) = hsl_to_rgb(&hsl);
            assert!(
                (r as i16 - r2 as i16).unsigned_abs() <= 1
                    && (g as i16 - g2 as i16).unsigned_abs() <= 1
                    && (b as i16 - b2 as i16).unsigned_abs() <= 1,
                "HSL roundtrip failed for {hex}: ({r},{g},{b}) -> ({r2},{g2},{b2})"
            );
        }
    }

    #[test]
    fn shift_lightness_works() {
        // Shifting lightness of black up should produce a non-black color
        let lighter = shift_lightness("#000000", 0.5);
        assert_ne!(lighter, "#000000");
        // Shifting lightness of white down should produce a non-white color
        let darker = shift_lightness("#ffffff", -0.5);
        assert_ne!(darker, "#ffffff");
    }

    #[test]
    fn minimal_theme_resolves() {
        let toml = r##"
            name = "Minimal"
            variant = "dark"

            [palette]
            bg = "#1a1b26"
            fg = "#c0caf5"
            accent = "#7aa2f7"
            red = "#f7768e"
            orange = "#ff9e64"
            yellow = "#e0af68"
            green = "#9ece6a"
            cyan = "#7dcfff"
            blue = "#7aa2f7"
            magenta = "#bb9af7"
        "##;
        let tf = parse_theme(toml).expect("Minimal theme should parse");
        let resolved = resolve_theme("minimal", &tf);
        assert_eq!(resolved.id, "minimal");
        assert_eq!(resolved.name, "Minimal");
        assert!(!resolved.is_light);
        // All derived fields should be populated
        assert!(!resolved.bg_dark.is_empty());
        assert!(!resolved.bg_highlight.is_empty());
        assert!(!resolved.bg_surface.is_empty());
        assert!(!resolved.border.is_empty());
        assert!(!resolved.fg_muted.is_empty());
        assert!(!resolved.fg_comment.is_empty());
        assert!(!resolved.syntax_keyword.is_empty());
        // Terminal palette should be auto-derived
        assert_eq!(resolved.terminal_palette.len(), 16);
    }
}
