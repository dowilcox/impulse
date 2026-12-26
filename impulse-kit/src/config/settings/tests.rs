use super::*;

#[test]
fn window_state_changes_nothing_on_screen() {
    let settings = Settings::default();
    let mut resized = settings.clone();
    resized.window_width += 100;
    resized.window_height += 100;
    resized.sidebar_width += 20;
    resized.open_files = vec!["/p/a.rs".into()];
    resized.last_directory = "/p".into();
    assert!(settings.looks_like(&resized));
    let mut themed = resized.clone();
    themed.color_scheme = "dracula".into();
    assert!(!settings.looks_like(&themed));
    let mut font = settings.clone();
    font.font_size += 1;
    assert!(!settings.looks_like(&font));
}

#[test]
fn defaults_round_trip() {
    let defaults = Settings::default();
    assert_eq!(Settings::from_json(&defaults.to_json()), defaults);
    assert_eq!(
        Settings::KEYS.len(),
        defaults.to_json().as_object().unwrap().len()
    );
    assert_eq!(defaults.get("workspace_trust"), Some(json!(true)));
    assert_eq!(defaults.color_scheme, "nord");
}

#[test]
fn the_notification_sound_is_ack_unless_chosen() {
    assert_eq!(Settings::default().notification_sound, "ack");
    assert_eq!(Settings::from_json(&json!({})).notification_sound, "ack");
    // Loaded settings are validated (`validate`), as the store does.
    let load = |value: Value| {
        let mut settings = Settings::from_json(&value);
        settings.validate();
        settings
    };
    for value in [json!("beep"), json!(true), json!(false)] {
        assert_eq!(
            load(json!({ "notification_sound": value })).notification_sound,
            "ack",
            "{value} isn't a sound"
        );
    }
    for name in ["two-tone", "chime", "off"] {
        let chosen = load(json!({ "notification_sound": name }));
        assert_eq!(chosen.notification_sound, name);
        assert_eq!(chosen.to_json()["notification_sound"], json!(name));
    }
    let schema = json_schema();
    assert_eq!(
        schema["properties"]["notification_sound"]["enum"],
        json!(["ack", "two-tone", "chime", "off"])
    );
    assert_eq!(
        schema["properties"]["notification_sound"]["default"],
        json!("ack")
    );
}

#[test]
fn decoding_is_per_key() {
    let settings = Settings::from_json(&json!({
        "font_size": "big",
        "tab_width": 2,
        "terminal_font_size": 16.0,
        "color_scheme": "dracula",
        "unknown_key": 1,
        "custom_keybindings": [{"key": "Cmd+K", "command": "ls"}],
        "commands_on_save": [{"name": "x", "command": "y", "file_pattern": "*.rs"}],
        "file_type_overrides": [{"pattern": "*.go", "use_spaces": false}],
    }));
    assert_eq!(settings.font_size, 14, "a mistyped value takes its default");
    assert_eq!(settings.tab_width, 2);
    assert_eq!(settings.terminal_font_size, 16);
    assert_eq!(settings.color_scheme, "dracula");
    assert_eq!(settings.custom_keybindings[0].args, Vec::<String>::new());
    assert!(
        settings.commands_on_save.is_empty(),
        "every key of a command on save is required, as in the Swift app"
    );
    assert_eq!(settings.file_type_overrides[0].use_spaces, Some(false));
    let encoded = settings.to_json();
    assert_eq!(
        encoded["file_type_overrides"][0],
        json!({"pattern": "*.go", "use_spaces": false}),
        "unset overrides are left out"
    );
}

#[test]
fn validation_clamps_and_normalizes() {
    let mut settings = Settings::from_json(&json!({
        "font_size": 400, "terminal_scrollback": 5, "terminal_minimum_contrast": 50.0,
        "sidebar_width": 20, "terminal_cursor_shape": "Bar", "terminal_option_as_meta": "LEFT",
        "agent_task_creation": "sometimes", "agent_tool_terminal_output": "all",
        "agent_request_prompts": "popup",
        "agent_task_messages": "sometimes", "agent_workspaces": "sometimes",
        "agent_terminal_commands": "yes",
        "window_width": 100, "window_height": 99999,
    }));
    settings.validate();
    assert_eq!(settings.font_size, 72);
    assert_eq!(settings.terminal_scrollback, 100);
    assert_eq!(settings.terminal_minimum_contrast, 21.0);
    assert_eq!(settings.sidebar_width, 100);
    assert_eq!(settings.terminal_cursor_shape, "beam");
    assert_eq!(settings.terminal_option_as_meta, "left");
    assert_eq!(settings.agent_task_creation, "ask");
    assert_eq!(settings.agent_request_prompts, "inbox");
    assert_eq!(settings.agent_task_messages, "ask");
    assert_eq!(settings.agent_task_notifications, "auto");
    let mut custom = Settings::from_json(&json!({"agent_task_notifications": "off"}));
    custom.validate();
    assert_eq!(custom.agent_task_notifications, "off");
    let mut invalid = Settings::from_json(&json!({"agent_task_notifications": "loud"}));
    invalid.validate();
    assert_eq!(invalid.agent_task_notifications, "auto");
    assert_eq!(settings.agent_tool_terminal_output, "workspace");
    assert_eq!(settings.agent_workspaces, "allow");
    assert_eq!(settings.agent_terminal_commands, "type");
    assert_eq!(
        (settings.window_width, settings.window_height),
        (400, 10000)
    );
}

#[test]
fn fonts_move_off_old_defaults() {
    let mut settings = Settings {
        font_family: "SF Mono".into(),
        terminal_font_family: "Menlo".into(),
        ..Settings::default()
    };
    assert!(settings.migrate_default_font());
    assert_eq!(settings.font_family, "JetBrains Mono");
    assert_eq!(settings.terminal_font_family, "Menlo");
    assert!(!settings.migrate_default_font());
}

#[test]
fn merge_keeps_both_sides() {
    let base = Settings::default();
    let ours = Settings {
        font_size: 18,
        ..base.clone()
    };
    let theirs = Settings {
        tab_width: 2,
        font_size: 12,
        ..base.clone()
    };
    let merged = Settings::merged(&ours, &theirs, &base);
    assert_eq!((merged.font_size, merged.tab_width), (18, 2));
    assert_eq!(Settings::merged(&base, &theirs, &base), theirs);
}

#[test]
fn indentation_per_file() {
    let settings = Settings::from_json(&json!({
        "file_type_overrides": [
            {"pattern": "*.go", "use_spaces": false},
            {"pattern": "*.go", "tab_width": 8},
        ],
    }));
    assert_eq!(settings.indentation("/x/main.go"), (8, false));
    assert_eq!(settings.indentation("/x/main.rs"), (4, true));
}

#[test]
fn catalog_keys_exist_and_schema_has_defaults() {
    let defaults = Settings::default();
    for item in catalog() {
        assert!(
            defaults.get(item.key).is_some(),
            "{} isn't a setting",
            item.key
        );
        assert!(item.schema().get("default").is_some());
    }
    let schema = json_schema();
    assert_eq!(schema["properties"]["font_size"]["maximum"], json!(72));
    assert_eq!(schema["properties"]["font_size"]["default"], json!(14));
    assert_eq!(
        schema["properties"]["default_task_agent"]["type"],
        json!("string")
    );
    assert_eq!(
        schema["properties"]["default_task_agent"]["default"],
        json!("")
    );
    assert_eq!(
        schema["properties"]["terminal_input_chips"]["default"],
        json!("divergent")
    );
    assert_eq!(
        schema["properties"]["terminal_input_chips"]["enum"],
        json!(["divergent", "all", "hidden"])
    );
    assert_eq!(
        schema["properties"]["pane_headers"]["default"],
        json!("splits")
    );
    assert_eq!(
        schema["properties"]["pane_headers"]["enum"],
        json!(["splits", "always", "never"])
    );
    assert_eq!(
        schema["properties"]["toast_position"]["default"],
        json!("top_right")
    );
    assert_eq!(
        schema["properties"]["toast_position"]["enum"],
        json!(["top_right", "top_center", "bottom_right", "bottom_center"])
    );
    assert_eq!(
        schema["properties"]["agent_task_messages"]["default"],
        json!("ask")
    );
    assert_eq!(
        schema["properties"]["agent_task_messages"]["enum"],
        json!(["ask", "trusted_projects", "always", "off"])
    );
    let mut always_msgs = Settings::from_json(&json!({ "agent_task_messages": "always" }));
    always_msgs.validate();
    assert_eq!(always_msgs.agent_task_messages, "always");
    assert_eq!(
        schema["properties"]["agent_request_prompts"]["default"],
        json!("inbox")
    );
    assert_eq!(
        schema["properties"]["agent_request_prompts"]["enum"],
        json!(["inbox", "modal"])
    );
    let mut modal_prompts = Settings::from_json(&json!({ "agent_request_prompts": "modal" }));
    modal_prompts.validate();
    assert_eq!(modal_prompts.agent_request_prompts, "modal");
    let mut invalid_toast = Settings::from_json(&json!({ "toast_position": "middle" }));
    invalid_toast.validate();
    assert_eq!(invalid_toast.toast_position, "top_right");
    assert_eq!(
        schema["properties"]["editor_breadcrumbs"]["type"],
        json!("boolean")
    );
    assert_eq!(
        schema["properties"]["editor_breadcrumbs"]["default"],
        json!(true)
    );
    let mut invalid_pane = Settings::from_json(&json!({ "pane_headers": "sometimes" }));
    invalid_pane.validate();
    assert_eq!(invalid_pane.pane_headers, "splits");
    assert!(schema["properties"]["color_scheme"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("nord")));
    assert_eq!(
        schema["properties"]["appearance_mode"]["default"],
        json!("manual")
    );
    assert_eq!(
        schema["properties"]["appearance_mode"]["enum"],
        json!(["manual", "system"])
    );
    assert_eq!(
        schema["properties"]["dark_color_scheme"]["default"],
        json!("nord")
    );
    assert!(schema["properties"]["dark_color_scheme"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("nord")));
    assert_eq!(
        schema["properties"]["light_color_scheme"]["default"],
        json!("harbor")
    );
    assert!(schema["properties"]["light_color_scheme"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("harbor")));
}

#[test]
fn appearance_mode_settings_validate_and_resolve() {
    let defaults = Settings::default();
    assert_eq!(defaults.appearance_mode, "manual");
    assert_eq!(defaults.dark_color_scheme, "nord");
    assert_eq!(defaults.light_color_scheme, "harbor");
    assert_eq!(defaults.effective_color_scheme(false), "nord");
    assert_eq!(defaults.effective_color_scheme(true), "nord");

    // Manual mode always uses color_scheme regardless of system_is_light.
    let manual = Settings {
        appearance_mode: "manual".into(),
        color_scheme: "dracula".into(),
        dark_color_scheme: "tokyo-night".into(),
        light_color_scheme: "github-light".into(),
        ..Settings::default()
    };
    assert_eq!(manual.effective_color_scheme(false), "dracula");
    assert_eq!(manual.effective_color_scheme(true), "dracula");

    // System mode selects dark_color_scheme or light_color_scheme.
    let system = Settings {
        appearance_mode: "system".into(),
        ..manual.clone()
    };
    assert_eq!(system.effective_color_scheme(false), "tokyo-night");
    assert_eq!(system.effective_color_scheme(true), "github-light");

    // Validation normalizes appearance_mode.
    let mut upper = Settings::from_json(&json!({ "appearance_mode": "SYSTEM" }));
    upper.validate();
    assert_eq!(upper.appearance_mode, "system");
    let mut bogus = Settings::from_json(&json!({ "appearance_mode": "auto" }));
    bogus.validate();
    assert_eq!(bogus.appearance_mode, "manual");

    // looks_like treats all three appearance keys as visible changes.
    for changed in [
        Settings {
            appearance_mode: "system".into(),
            ..defaults.clone()
        },
        Settings {
            dark_color_scheme: "dracula".into(),
            ..defaults.clone()
        },
        Settings {
            light_color_scheme: "github-light".into(),
            ..defaults.clone()
        },
    ] {
        assert!(!defaults.looks_like(&changed));
    }

    // settings_schema accepts valid values and rejects invalid appearance_mode.
    let ok = crate::settings_schema::problems(
        r#"{"appearance_mode": "system", "dark_color_scheme": "nord", "light_color_scheme": "harbor"}"#,
    );
    assert!(ok.is_empty(), "unexpected diagnostics: {ok:?}");
    let bad = crate::settings_schema::problems(r#"{"appearance_mode": "auto"}"#);
    assert_eq!(bad.len(), 1);
}

#[test]
fn file_load_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut file = SettingsFile::new(path.clone());
    let settings = file.load(false).unwrap();
    assert_eq!(settings, Settings::default(), "no file: defaults");
    assert_eq!(file.save(&settings), SaveOutcome::Saved);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(!file.changed_on_disk());

    // Changed outside Impulse: saving doesn't overwrite it.
    std::fs::write(&path, r#"{"font_size": 20}"#).unwrap();
    assert!(file.changed_on_disk());
    let ours = Settings {
        tab_width: 3,
        ..settings.clone()
    };
    assert_eq!(file.save(&ours), SaveOutcome::ChangedOnDisk);
    let theirs = file.load(true).unwrap();
    assert_eq!(theirs.font_size, 20);
    let merged = Settings::merged(&ours, &theirs, &settings);
    assert_eq!(file.save(&merged), SaveOutcome::Saved);
    let reread = SettingsFile::new(path.clone()).load(false).unwrap();
    assert_eq!((reread.font_size, reread.tab_width), (20, 3));
}

#[test]
fn a_broken_file_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "{ not json").unwrap();
    let mut file = SettingsFile::new(path.clone());
    assert_eq!(file.load(false), Some(Settings::default()));
    let warning = file.warning.clone().unwrap();
    assert!(warning.using_defaults);
    let backup = warning.backup_path.unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{ not json");
    assert_eq!(file.save(&Settings::default()), SaveOutcome::Failed);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");

    // Fixed while running: loads, and saves again.
    std::fs::write(&path, r#"{"tab_width": 2}"#).unwrap();
    assert_eq!(file.load(true).unwrap().tab_width, 2);
    assert!(file.warning.is_none());
    assert_eq!(file.save(&Settings::default()), SaveOutcome::Saved);

    // Broken while running: the caller keeps what it has.
    std::fs::write(&path, "[").unwrap();
    assert_eq!(file.load(true), None);
    assert!(!file.warning.as_ref().unwrap().using_defaults);
}
