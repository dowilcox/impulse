//! Impulse's pure logic: no UI, no platform frameworks, so everything here
//! is testable on any OS. Its built-in files (themes, shell integration,
//! the opencode plugin) are in `resources/`, compiled in.
//!
//! The first modules are the Rust originals from tag `v0.29.0`, checked
//! against the golden fixtures (`tests/fixtures/`).

pub mod accessible_text;
pub mod agents;
pub mod automount;
pub mod bracket_pairs;
pub mod buffer_edits;
pub mod child_process;
pub mod chrome;
pub mod close_risk;
pub mod command_palette;
pub mod completion;
pub mod css_color;
pub mod dates;
pub mod directory_lister;
pub mod document_symbols;
pub mod drag_reorder;
pub mod file_tree;
pub mod fuzzy;
pub mod git;
pub mod glob;
pub mod grouped_order;
pub mod hidden_text;
pub mod history;
pub mod key_encoder;
pub mod keybindings;
pub mod kitty_keyboard;
pub mod layout_tree;
pub mod line_edits;
pub mod linked_tags;
pub mod listening_ports;
pub mod markdown_blocks;
pub mod markdown_page;
pub mod markdown_preview;
pub mod markdown_theme;
pub mod menus;
pub mod mermaid;
pub mod minimap;
pub mod monaco_theme;
pub mod occurrences;
pub mod path_labels;
pub mod paths;
pub mod problems;
pub mod project;
pub mod project_replace;
pub mod recent_workspaces;
pub mod review_comments;
pub mod safe_fs;
pub mod save_command;
pub mod search_result;
pub mod session;
pub mod settings;
pub mod settings_schema;
pub mod shell;
pub mod shell_parser;
pub mod sticky_scroll;
pub mod svg_preview;
pub mod terminal_find;
pub mod terminal_hints;
pub mod terminal_paths;
pub mod text_file;
pub mod theme;
pub mod tree_expansion;
pub mod trust;
pub mod update_checker;
pub mod uri;
pub mod vim;
pub mod word_completions;
