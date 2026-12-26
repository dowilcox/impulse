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
