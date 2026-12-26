//! Impulse's pure logic: no UI, no platform frameworks, so everything here
//! is testable on any OS. Its built-in files (themes, shell integration,
//! the opencode plugin, the pi extension) are in `resources/`, compiled in.

pub mod agents;
pub mod appearance;
pub mod completion;
pub mod config;
pub mod editor;
pub mod fs;
pub mod git;
pub mod history;
pub mod mermaid;
pub mod preview;
pub mod project;
pub mod shell;
pub mod terminal;
pub mod vim;
pub mod workbench;

// Flat module re-exports so callers can use either `impulse_kit::theme` or
// `impulse_kit::appearance::theme`.
pub use appearance::{chrome, css_color, theme};
pub use config::{keybindings, menus, settings, settings_schema};
pub use editor::{
    bracket_pairs, document_symbols, line_edits, linked_tags, minimap, occurrences, save_command,
    sticky_scroll, text_file, word_completions,
};
pub use fs::{
    automount, directory_lister, file_tree, glob, path_labels, paths, safe_fs, tree_expansion,
    trust, uri,
};
pub use preview::{markdown_blocks, markdown_page, markdown_preview, markdown_theme, svg_preview};
pub use terminal::{key_encoder, kitty_keyboard, terminal_find, terminal_hints, terminal_paths};
pub use workbench::{
    accessible_text, child_process, close_risk, command_palette, dates, fuzzy, grouped_order,
    hidden_text, layout_tree, listening_ports, problems, project_replace, recent_workspaces,
    review_comments, search_result, session, shell_parser, update_checker,
};
