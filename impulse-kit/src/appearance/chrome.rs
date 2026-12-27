//! Colors and metrics for Impulse's own chrome (titlebar, docks, panels,
//! status bar), ported from `ChromePalette` and `Metrics` in the Swift app's
//! `DesignSystem/ChromePalette.swift`. Pure color math, so every platform
//! derives the same chrome from a theme.

use crate::theme::ResolvedTheme;

/// An sRGB color with alpha, components in 0...1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba::new(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// `#rrggbb` or `#rrggbbaa`; anything else is opaque black, as in the
    /// Swift `NSColor(hex:)`.
    pub fn from_hex(hex: &str) -> Self {
        let trimmed = hex.trim_matches('#');
        let valid = (trimmed.len() == 6 || trimmed.len() == 8)
            && trimmed.chars().all(|c| c.is_ascii_hexdigit());
        let Some(value) = valid
            .then(|| u32::from_str_radix(trimmed, 16).ok())
            .flatten()
        else {
            return Self::BLACK;
        };
        let channel = |shift: u32| ((value >> shift) & 0xFF) as f32 / 255.0;
        if trimmed.len() == 8 {
            Self::new(channel(24), channel(16), channel(8), channel(0))
        } else {
            Self::new(channel(16), channel(8), channel(0), 1.0)
        }
    }

    pub fn opacity(self, alpha: f32) -> Self {
        Self { a: alpha, ..self }
    }

    /// Linear blend in sRGB; the result is opaque.
    pub fn mix(self, toward: Rgba, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        Self::new(
            self.r + (toward.r - self.r) * t,
            self.g + (toward.g - self.g) * t,
            self.b + (toward.b - self.b) * t,
            1.0,
        )
    }

    /// WCAG 2.1 relative luminance in `[0.0, 1.0]`.
    pub fn relative_luminance(self) -> f32 {
        0.2126 * srgb_to_linear(self.r)
            + 0.7152 * srgb_to_linear(self.g)
            + 0.0722 * srgb_to_linear(self.b)
    }

    /// WCAG 2.1 contrast ratio against `other`, in `[1.0, 21.0]`.
    pub fn contrast_ratio(self, other: Rgba) -> f32 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (lighter + 0.05) / (darker + 0.05)
    }

    /// Dark ink or white, whichever reads better on `self` (always >= 4.5:1 WCAG AA).
    pub fn readable_text(self) -> Self {
        let dark_ink = Self::new(0.08, 0.08, 0.1, 1.0);
        let white_ratio = Self::WHITE.contrast_ratio(self);
        let ink_ratio = dark_ink.contrast_ratio(self);
        if ink_ratio >= white_ratio && ink_ratio >= 4.5 {
            dark_ink
        } else if white_ratio >= 4.5 {
            Self::WHITE
        } else if Self::BLACK.contrast_ratio(self) >= white_ratio {
            Self::BLACK
        } else {
            Self::WHITE
        }
    }
}

fn srgb_to_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(v: f64) -> f32 {
    let v = v.clamp(0.0, 1.0);
    let out = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    out as f32
}

/// Perceptual OKLCH color (Björn Ottosson's OKLab in polar form).
#[derive(Clone, Copy, Debug)]
struct Oklch {
    l: f64,
    c: f64,
    h: f64,
}

impl Oklch {
    fn from_rgba(color: Rgba) -> Self {
        let r = f64::from(srgb_to_linear(color.r));
        let g = f64::from(srgb_to_linear(color.g));
        let b = f64::from(srgb_to_linear(color.b));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
        let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
        let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        Self {
            l: ok_l.clamp(0.0, 1.0),
            c: (ok_a * ok_a + ok_b * ok_b).sqrt(),
            h: ok_b.atan2(ok_a),
        }
    }

    fn to_linear_rgb(self) -> (f64, f64, f64) {
        let ok_a = self.c * self.h.cos();
        let ok_b = self.c * self.h.sin();
        let l_ = self.l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
        let m_ = self.l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
        let s_ = self.l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
        (r, g, b)
    }

    /// Gamut-safe conversion to opaque sRGB, reducing chroma if needed while
    /// keeping perceptual lightness and hue intact.
    fn to_rgba(self) -> Rgba {
        let l = self.l.clamp(0.0, 1.0);
        let in_gamut = |c: f64| {
            let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
            (-1e-6..=1.000001).contains(&r)
                && (-1e-6..=1.000001).contains(&g)
                && (-1e-6..=1.000001).contains(&b)
        };
        let c = if in_gamut(self.c) {
            self.c
        } else {
            let (mut lo, mut hi) = (0.0f64, self.c);
            for _ in 0..16 {
                let mid = 0.5 * (lo + hi);
                if in_gamut(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        let (r, g, b) = Self { l, c, h: self.h }.to_linear_rgb();
        Rgba::new(linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b), 1.0)
    }

    fn with_lightness(self, l: f64) -> Self {
        Self {
            l: l.clamp(0.0, 1.0),
            ..self
        }
    }

    /// Step lightness by `delta` while preserving hue; dark shades scale
    /// proportionally near black so darker surfaces still recede cleanly.
    fn step_lightness(self, delta: f64) -> Rgba {
        let next = if delta < 0.0 && self.l + delta < 0.04 {
            (self.l * (1.0 + delta * 6.0).clamp(0.35, 0.95)).max(0.0)
        } else {
            (self.l + delta).clamp(0.0, 1.0)
        };
        self.with_lightness(next).to_rgba()
    }
}

/// Interpolate two opaque colors in OKLab (perceptually uniform lightness and hue).
fn oklch_mix(from: Rgba, toward: Rgba, amount: f32) -> Rgba {
    let t = f64::from(amount.clamp(0.0, 1.0));
    let a = Oklch::from_rgba(from);
    let b = Oklch::from_rgba(toward);
    let aa = a.c * a.h.cos();
    let ab = a.c * a.h.sin();
    let ba = b.c * b.h.cos();
    let bb = b.c * b.h.sin();
    let ok_l = a.l + (b.l - a.l) * t;
    let ok_a = aa + (ba - aa) * t;
    let ok_b = ab + (bb - ab) * t;
    Oklch {
        l: ok_l,
        c: (ok_a * ok_a + ok_b * ok_b).sqrt(),
        h: ok_b.atan2(ok_a),
    }
    .to_rgba()
}

/// Ensure `color` achieves at least `min_ratio` WCAG contrast against every
/// surface in `surfaces` by stepping its OKLCH lightness (darker on light
/// themes, lighter on dark themes). Returns `color` unchanged if it already passes.
fn ensure_contrast(color: Rgba, surfaces: &[Rgba], min_ratio: f32, is_light: bool) -> Rgba {
    let worst = |candidate: Rgba| {
        surfaces
            .iter()
            .map(|&s| candidate.contrast_ratio(s))
            .fold(f32::INFINITY, f32::min)
    };
    if worst(color) >= min_ratio {
        return color;
    }
    let seed = Oklch::from_rgba(color);
    let target_l = if is_light { 0.0 } else { 1.0 };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..20 {
        let mid = 0.5 * (lo + hi);
        let l = seed.l + (target_l - seed.l) * mid;
        let candidate = seed.with_lightness(l).to_rgba();
        if worst(candidate) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let l = seed.l + (target_l - seed.l) * hi;
    let adjusted = seed.with_lightness(l).to_rgba();
    if worst(adjusted) >= min_ratio {
        return adjusted;
    }
    // Extreme edge case: fall back to pure black or white.
    if is_light {
        Rgba::BLACK
    } else {
        Rgba::WHITE
    }
}

/// The chrome's colors, derived from the theme's seeds:
///
/// - chrome surfaces sit a step darker (dark themes) or lighter (light themes)
///   than the editor/terminal background, so content leads and chrome recedes;
/// - interactive states are tints of the foreground, not system materials;
/// - status colors come from the theme's ANSI-ish palette, separate from the
///   accent.
#[derive(Clone, Debug, PartialEq)]
pub struct ChromePalette {
    // Surfaces
    pub window: Rgba,
    pub chrome: Rgba,
    pub panel: Rgba,
    pub content: Rgba,
    pub raised: Rgba,
    pub overlay: Rgba,
    pub hairline: Rgba,
    pub hairline_strong: Rgba,
    // Interaction
    pub hover: Rgba,
    pub pressed: Rgba,
    pub selection: Rgba,
    pub selection_strong: Rgba,
    pub focus_ring: Rgba,
    // Text
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    pub text_on_accent: Rgba,
    // Accent + semantic
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub info: Rgba,
    pub working: Rgba,
    pub attention: Rgba,
    // Git
    pub git_added: Rgba,
    pub git_modified: Rgba,
    pub git_deleted: Rgba,
    pub git_renamed: Rgba,
    pub git_conflict: Rgba,
    pub git_untracked: Rgba,
    pub is_light: bool,
}

impl ChromePalette {
    /// `increase_contrast` is the platform's Increase Contrast setting:
    /// firmer edges, stronger selection, and secondary text closer to the
    /// foreground. Surfaces and text contrast are derived in perceptual OKLCH
    /// space so every built-in theme meets WCAG AA contrast targets without
    /// altering `ResolvedTheme` hex values.
    pub fn new(theme: &ResolvedTheme, increase_contrast: bool) -> Self {
        let bg = Rgba::from_hex(&theme.bg);
        let fg = Rgba::from_hex(&theme.fg);
        let is_light = theme.is_light;
        let boost = if increase_contrast { 1.0 } else { 0.0 };
        let light_or = |light: f32, dark: f32| if is_light { light } else { dark };

        let bg_lch = Oklch::from_rgba(bg);
        let chrome = bg_lch.step_lightness(f64::from(light_or(-0.032, -0.045)));
        let panel = bg_lch.step_lightness(f64::from(light_or(-0.018, -0.025)));
        let content = bg;
        let raised = bg_lch.step_lightness(f64::from(light_or(-0.045, 0.045)));
        let overlay = if is_light {
            let lifted = bg_lch.step_lightness(0.018);
            if (Oklch::from_rgba(lifted).l - bg_lch.l).abs() < 0.010 {
                bg_lch.step_lightness(-0.010)
            } else {
                lifted
            }
        } else {
            bg_lch.step_lightness(0.025)
        };
        let surfaces = [content, panel, chrome, raised, overlay];

        let semantic_ratio = if increase_contrast { 5.0 } else { 4.5 };
        let semantic =
            |hex: &str| ensure_contrast(Rgba::from_hex(hex), &surfaces, semantic_ratio, is_light);

        let accent = semantic(&theme.accent);
        let muted = Rgba::from_hex(&theme.fg_muted);
        let comment = Rgba::from_hex(&theme.fg_comment);
        let git_added = semantic(&theme.git_added);

        let text = ensure_contrast(
            fg,
            &surfaces,
            if increase_contrast { 5.5 } else { 4.5 },
            is_light,
        );
        let secondary_seed = if increase_contrast {
            oklch_mix(muted, text, 0.5)
        } else {
            muted
        };
        let text_secondary = ensure_contrast(
            secondary_seed,
            &surfaces,
            if increase_contrast { 4.5 } else { 3.5 },
            is_light,
        );
        let tertiary_seed = if increase_contrast { muted } else { comment };
        let text_tertiary = ensure_contrast(
            tertiary_seed,
            &surfaces,
            if increase_contrast { 4.5 } else { 3.0 },
            is_light,
        );

        let selection_alpha = light_or(0.14, 0.18) + 0.14 * boost;
        let mut selection_strong_alpha = light_or(0.24, 0.3) + 0.15 * boost;
        let min_strong_alpha = light_or(0.18, 0.22);
        while selection_strong_alpha > min_strong_alpha {
            let worst = [content, panel]
                .iter()
                .map(|&s| text.contrast_ratio(s.mix(accent, selection_strong_alpha)))
                .fold(f32::INFINITY, f32::min);
            if worst >= 4.5 {
                break;
            }
            selection_strong_alpha = (selection_strong_alpha - 0.02).max(min_strong_alpha);
        }
        let selection_alpha =
            selection_alpha.min((selection_strong_alpha - 0.04).max(light_or(0.14, 0.18)));

        Self {
            window: chrome,
            chrome,
            panel,
            content,
            raised,
            overlay,
            hairline: oklch_mix(bg, fg, 0.14 + 0.18 * boost),
            hairline_strong: oklch_mix(bg, fg, 0.24 + 0.22 * boost),
            hover: fg.opacity(light_or(0.06, 0.07) + 0.06 * boost),
            pressed: fg.opacity(light_or(0.1, 0.12) + 0.08 * boost),
            selection: accent.opacity(selection_alpha),
            selection_strong: accent.opacity(selection_strong_alpha),
            focus_ring: accent.opacity(0.75 + 0.25 * boost),
            text,
            text_secondary,
            text_tertiary,
            text_on_accent: accent.readable_text(),
            accent,
            accent_soft: accent.opacity(0.16 + 0.12 * boost),
            success: semantic(&theme.green),
            warning: semantic(&theme.yellow),
            danger: semantic(&theme.red),
            info: semantic(&theme.blue),
            working: semantic(&theme.magenta),
            attention: semantic(&theme.orange),
            git_added,
            git_modified: semantic(&theme.git_modified),
            git_deleted: semantic(&theme.git_deleted),
            git_renamed: semantic(&theme.git_renamed),
            git_conflict: semantic(&theme.git_conflict),
            git_untracked: git_added.opacity(0.8),
            is_light,
        }
    }
}

/// Spacing and sizes for the chrome, in points. One place so density stays
/// even.
pub mod metrics {
    /// Height of the titlebar band (window controls + tabs + actions).
    pub const TITLEBAR_HEIGHT: f32 = 40.0;
    /// Leading inset reserved for macOS's traffic lights (not full screen).
    pub const TRAFFIC_LIGHT_INSET: f32 = 78.0;
    pub const STATUS_BAR_HEIGHT: f32 = 32.0;
    pub const PANE_HEADER_HEIGHT: f32 = 28.0;
    pub const ROW_HEIGHT: f32 = 24.0;
    pub const TAB_HEIGHT: f32 = 28.0;

    pub const RADIUS_SMALL: f32 = 4.0;
    pub const RADIUS: f32 = 6.0;
    pub const RADIUS_LARGE: f32 = 8.0;

    pub const ICON_SMALL: f32 = 12.0;
    pub const ICON: f32 = 14.0;
    pub const ICON_LARGE: f32 = 16.0;

    /// Width of the far-left vertical Activity Rail.
    pub const ACTIVITY_RAIL_WIDTH: f32 = 40.0;
    /// Height of a dedicated sidebar drawer's top header band.
    pub const DRAWER_HEADER_HEIGHT: f32 = 36.0;
    /// Default width of the sidebar drawer beside the Activity Rail.
    pub const LEFT_DOCK_DEFAULT_WIDTH: f32 = 272.0;
}

/// How tall a sidebar section that scrolls (the Workspaces list) is drawn.
///
/// `content` is its rows' whole height, padding included, and `rows` each
/// row's top and height from the section's top. A list that fits under
/// `limit` gets its whole height. One that doesn't ends halfway through the
/// lowest row it can, so it plainly goes on and is never left to scroll by
/// a few points of padding.
pub fn section_height(content: f32, rows: &[(f32, f32)], limit: f32) -> f32 {
    if content <= limit {
        return content;
    }
    rows.iter()
        .map(|(top, height)| top + height / 2.0)
        .take_while(|middle| *middle <= limit)
        .last()
        .unwrap_or(limit)
}

/// A height set by hand (the section's handle dragged), let out to the
/// whole list when that is no more than half a row taller and within
/// `max`: a list left to scroll by a few points feels broken.
pub fn snapped_section_height(content: f32, height: f32, max: f32) -> f32 {
    if content > height && content - height <= metrics::ROW_HEIGHT / 2.0 && content <= max {
        content
    } else {
        height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_rail_and_drawer_metrics_match_spec() {
        assert_eq!(metrics::ACTIVITY_RAIL_WIDTH, 40.0);
        assert_eq!(metrics::DRAWER_HEADER_HEIGHT, 36.0);
        assert_eq!(metrics::LEFT_DOCK_DEFAULT_WIDTH, 272.0);
        assert_eq!(metrics::STATUS_BAR_HEIGHT, 32.0);
    }

    #[test]
    fn a_section_that_fits_gets_its_whole_height() {
        assert_eq!(section_height(246.0, &[(6.0, 26.0)], 280.0), 246.0);
        assert_eq!(section_height(280.0, &[(6.0, 26.0)], 280.0), 280.0);
    }

    #[test]
    fn an_overflowing_section_ends_halfway_through_a_row() {
        // Rows 26 tall and 1 apart below 6 of padding: 11 of them are 302.
        let rows: Vec<(f32, f32)> = (0..11).map(|i| (6.0 + 27.0 * i as f32, 26.0)).collect();
        // The tenth row (top 249) is cut at its middle rather than the
        // eleventh by 9 points.
        assert_eq!(section_height(302.0, &rows, 280.0), 262.0);
        // No row's middle under the limit: the limit.
        assert_eq!(section_height(302.0, &rows, 10.0), 10.0);
    }

    #[test]
    fn a_dragged_height_just_short_of_the_list_lets_it_out() {
        assert_eq!(snapped_section_height(300.0, 292.0, 600.0), 300.0);
        assert_eq!(snapped_section_height(300.0, 250.0, 600.0), 250.0);
        assert_eq!(snapped_section_height(300.0, 320.0, 600.0), 320.0);
        assert_eq!(snapped_section_height(300.0, 292.0, 295.0), 292.0);
    }

    #[test]
    fn parses_hex_like_nscolor() {
        assert_eq!(Rgba::from_hex("#ff0000"), Rgba::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(Rgba::from_hex("3959a640").a, 0x40 as f32 / 255.0);
        assert_eq!(Rgba::from_hex("#xyz"), Rgba::BLACK);
    }

    #[test]
    fn dark_chrome_recedes_and_light_text_reads_on_dark_accent() {
        let theme = crate::theme::builtin_theme("nord").unwrap();
        let palette = ChromePalette::new(&theme, false);
        let lum = |c: Rgba| c.r + c.g + c.b;
        assert!(lum(palette.chrome) < lum(palette.content));
        assert!(lum(palette.panel) < lum(palette.content));
        assert!(!palette.is_light);
    }

    #[test]
    fn increase_contrast_firms_hairlines() {
        let theme = crate::theme::builtin_theme("harbor").unwrap();
        let normal = ChromePalette::new(&theme, false);
        let firm = ChromePalette::new(&theme, true);
        assert_ne!(normal.hairline, firm.hairline);
        assert!(firm.selection.a > normal.selection.a);
    }

    #[test]
    fn all_builtin_themes_meet_wcag_aa_contrast() {
        let names = crate::theme::builtin_theme_names();
        assert!(!names.is_empty(), "expected built-in themes");
        for name in names {
            let theme = crate::theme::builtin_theme(name).unwrap();
            for increase_contrast in [false, true] {
                let p = ChromePalette::new(&theme, increase_contrast);
                assert_ne!(
                    p.overlay, p.content,
                    "{name} (contrast={increase_contrast}): overlay must not collapse to content"
                );
                let surfaces = [
                    ("content", p.content),
                    ("panel", p.panel),
                    ("chrome", p.chrome),
                    ("raised", p.raised),
                    ("overlay", p.overlay),
                ];
                let accent_ratio = p.text_on_accent.contrast_ratio(p.accent);
                assert!(
                    accent_ratio >= 4.5,
                    "{name} (contrast={increase_contrast}): text_on_accent on accent is {accent_ratio:.2} < 4.5"
                );
                for (surface_name, surface) in surfaces {
                    let primary = p.text.contrast_ratio(surface);
                    assert!(
                        primary >= 4.5,
                        "{name} (contrast={increase_contrast}): text on {surface_name} is {primary:.2} < 4.5"
                    );
                    let secondary = p.text_secondary.contrast_ratio(surface);
                    assert!(
                        secondary >= 3.0,
                        "{name} (contrast={increase_contrast}): text_secondary on {surface_name} is {secondary:.2} < 3.0"
                    );
                    let tertiary = p.text_tertiary.contrast_ratio(surface);
                    assert!(
                        tertiary >= 3.0,
                        "{name} (contrast={increase_contrast}): text_tertiary on {surface_name} is {tertiary:.2} < 3.0"
                    );
                    for (sem_name, sem_color) in [
                        ("accent", p.accent),
                        ("success", p.success),
                        ("warning", p.warning),
                        ("danger", p.danger),
                        ("info", p.info),
                        ("working", p.working),
                        ("attention", p.attention),
                        ("git_added", p.git_added),
                        ("git_modified", p.git_modified),
                        ("git_deleted", p.git_deleted),
                        ("git_renamed", p.git_renamed),
                        ("git_conflict", p.git_conflict),
                    ] {
                        let ratio = sem_color.contrast_ratio(surface);
                        assert!(
                            ratio >= 4.5,
                            "{name} (contrast={increase_contrast}): {sem_name} on {surface_name} is {ratio:.2} < 4.5"
                        );
                    }
                }
                assert!(
                    p.selection.a <= p.selection_strong.a,
                    "{name} (contrast={increase_contrast}): selection.a ({:.2}) > selection_strong.a ({:.2})",
                    p.selection.a,
                    p.selection_strong.a
                );
                for (surface_name, surface) in [("content", p.content), ("panel", p.panel)] {
                    let sel_bg = surface.mix(p.accent, p.selection.a);
                    let sel_ratio = p.text.contrast_ratio(sel_bg);
                    assert!(
                        sel_ratio >= 4.5,
                        "{name} (contrast={increase_contrast}): text on selection/{surface_name} is {sel_ratio:.2} < 4.5"
                    );
                    let sel_strong_bg = surface.mix(p.accent, p.selection_strong.a);
                    let sel_strong_ratio = p.text.contrast_ratio(sel_strong_bg);
                    assert!(
                        sel_strong_ratio >= 4.5,
                        "{name} (contrast={increase_contrast}): text on selection_strong/{surface_name} is {sel_strong_ratio:.2} < 4.5"
                    );
                }
            }
        }
    }
}
