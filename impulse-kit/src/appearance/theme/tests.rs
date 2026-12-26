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
