# `impulse-app` Architecture

`impulse-app` is the GPUI + GPUI Kit desktop application for macOS and Linux. Its source tree is organized into nine domain subdirectories under `impulse-app/src/` alongside `main.rs`, `util.rs`, and debug-only `debug_snapshot.rs`.

## Domain Modules

| Directory | Responsibility |
|---|---|
| `workbench/` | `Workbench` (`core.rs`, re-exported from `workbench/mod.rs`), `Workspace`, `Tab`, `Surface`, `chrome/` (`parts.rs` cached chrome regions, `widgets.rs` tab drag preview / buttons / `ChromeCheckbox`), `panes.rs` (`LayoutTree`, dividers, drag-to-split, zoom), `session.rs`, `close_flow.rs`, `commands.rs`, `menus.rs`, `window_frame.rs`, `instance.rs`, `tree_watch/`, `file_tree_actions.rs`, `trust.rs`, `search.rs`, `workspaces.rs` |
| `terminal/` | `TerminalView` (`view/mod.rs` + `view/grid_paint.rs` GPU grid/layer/row painting), `blocks.rs`, `input_bar.rs`, `find_bar.rs`, `glyphs.rs` (box-drawing/block quads), `images.rs` (kitty graphics textures & ⌘-preview), `command_editor.rs`, `command_history.rs`, `quick_terminal.rs`, `shell_launch.rs`, `bell.rs`, `port_scan.rs` |
| `editor/` | `EditorTab` (`tab.rs`), `actions.rs`, `brackets.rs`, `diff.rs` (inline & side-by-side diff view), `find.rs`, `find_bar.rs`, `git.rs` (gutter marks, blame, conflict view zones via `paint_conflicts`), `inlay.rs`, `keys.rs`, `links.rs`, `minimap.rs`, `peek.rs`, `vim.rs`, `watch.rs`, `lsp_hub.rs`, `save_pipeline.rs`, `workspace_edits.rs`, `untitled.rs`, `markdown_view.rs`, `markdown_text.rs`, `image_view.rs`, `image_files.rs` |
| `git/` | `RepositoryState` / `RepositoryStore` (`repository_state.rs`), `changes_panel.rs`, `actions.rs`, `branch_manager.rs`, `review_view/` (`mod.rs`, `comments.rs`, `find.rs`, `navigator.rs`, `selection.rs`, `syntax.rs`), `history_view/` (`mod.rs`, `menu.rs`), `history_panel.rs`, `history_actions.rs`, `workbench_review.rs` |
| `agents/` | `activity/` (`mod.rs`, `model.rs`, `rows.rs`, `render.rs`, `detail.rs`, `place.rs`, `prose.rs`, `overlaps.rs`, `snapshot.rs`), `messages/` (`mod.rs`, `workbench.rs`), `hooks.rs`, `tasks.rs`, `tracker.rs`, `process.rs`, `checkpoints.rs`, `composer.rs`, `toolbelt.rs`, `integration.rs`, `requests.rs`, `send.rs`, `notify.rs`, `views.rs` |
| `tasks/` | `lifecycle.rs` (re-exported from `tasks/mod.rs`), `sidebar/` (`mod.rs` Workspaces & Activity Scope drawers, `commands.rs` task commands / `OverlapList` / `WorkspaceDragPreview`), `sheet.rs`, `finish.rs`, `cleanup.rs`, `project_actions.rs`, `project_setup.rs`, `project_setup_model.rs`, `dependency_prompts.rs` |
| `control/` | `server.rs` (Unix control socket, peer-uid & descendant checks), `commands.rs`, `review.rs`, `window.rs` |
| `settings/` | `store.rs` (`SettingsStore`), `json.rs`, `view/` (`mod.rs`, `theme_studio.rs`), `keybindings_view.rs`, `kit_theme.rs`, `theme_watch.rs`, `display_options.rs`, `fonts.rs`, `file_icons.rs`, `base_rules.rs`, `resources.rs`, `badge.rs`, `notification_sound.rs`, `update_check.rs` |
| `ui/` | `palette.rs`, `search_panel.rs`, `problems_view.rs`, `overlays.rs`, `toasts.rs`, `alert.rs`, `context_menu.rs`, `links.rs`, `component_gallery.rs` (`#[cfg(debug_assertions)]`) |

## Key Subsystems & Invariants

### Workbench Chrome & Caching
- Each window is one `Workbench` entity opened through `crate::open_window` (allowing headless snapshots to keep windows off-screen).
- Chrome regions (`workbench/chrome/parts.rs`: titlebar, Activity Rail, drawers, `32px` unified bottom bar) are `ChromePart` views drawn `.cached()`. Only the bottom bar follows the cursor. `Workbench::follow` and `Workbench::sync_chrome` push pane state into cached chrome; `Workbench::follow_terminal` selectively invalidates Titlebar, Workspaces, StatusBar, and Scratch Panel based on `TerminalFollowKey`.
- Working spinners (`agents/views::working_ring`) record bounds via `parts::ring_place` and paint in `RingLayer` using `PaintQuad` + rotated SVG atlas sprites (`paint_ring_in` / `spinner`), avoiding per-frame path passes and chrome redraws.
- Panes are cached via `parts::kept` (except images and terminals, which cache `TerminalGrid`). Screen reader activation (`screen_reader_active`) de-caches `kept()` when assistive tech is attached.
- Closing tabs/panes/workspaces routes through `workbench/close_flow.rs` and stores a `SessionTab`/`SessionWorkspace` for `Workbench::reopen` and the Undo toast.

### Terminal Rendering & Input
- `TerminalView` (`terminal/view/mod.rs`) receives event-driven wakeups from `impulse_terminal::TerminalBackend`, draining via `DrainPace` (4 ms visible, 40 ms hidden; cut short on `is_urgent`).
- `TerminalGrid` is a separate cached view inside `TerminalView`; control-only changes (input bar, composer, spinner) call `TerminalView::notify_controls` so the grid is not redrawn.
- `Frame::paint` (`terminal/view/grid_paint.rs`) renders in explicit GPUI `paint_layer` passes (backgrounds, images under text, matches/selection, text via `ShapedRow`, underlines, images over text, cursor, chips, sticky header, hints). Box-drawing/block glyphs render as `PaintQuad` shapes (`terminal/glyphs.rs`), and `RowLayout` collapses blank shell padding between blocks.
- Smooth trackpad scrolling uses `part_row` + `set_extra_row`; `Tuck` scrolls the viewport above the live prompt when the input bar stands in for it.
- Cursor blinking (`terminal/command_editor::Blink`) runs only for the focused caret of the active window while drawn (`Blink::drawn`).

### Editor, LSP & Previews
- `EditorTab` wraps GPUI Kit's `Editor`/`EditorState` (vendored in `vendor/gpui-kit/` via `[patch.crates-io]`, patches marked `// Impulse:`).
- Saves route through `editor/save_pipeline.rs` (conflict-on-disk prompt; formatters and save commands run only in trusted folders). `editor/watch.rs` reloads clean buffers as one undoable edit.
- `editor/lsp_hub.rs` shares app-wide server instances keyed by `(server_id, project_root)` across windows, starting only in trusted folders (never above `WorkspaceTrust::trusting_folder`). Multi-file edits go through `editor/workspace_edits.rs`.
- `editor/markdown_view.rs` (`MarkdownPreview`) renders `impulse_kit::markdown_page::Page` rows in a GPUI `list` as a cached sibling pane beside the editor (`Workbench::editor_pane`) so caret blinks never redraw the preview. Fenced `mermaid` blocks render offline via `impulse_kit::mermaid` with background caching in `MermaidCache` keyed by `(source, MermaidTheme)`. File images go through `editor/image_files::show` with versioned keys so GPUI drops stale cached bitmaps.

### Review & History
- `ReviewView` (`git/review_view/`) renders a single GPUI `list` (`ListState`) of `Row`s, splicing only changed ranges on refresh. Diffs load off-thread via `impulse_git::scoped_diff::diffs_in_scope`, with tree-sitter syntax highlighting per side (`review_view/syntax.rs`) computed lazily off-thread and preserved across refreshes for unchanged `Arc<FileDiff>`s.
- Review comments persist in the data directory (`review/<digest>.json` via `impulse_kit::review_comments::CommentStore`), never inside the git repository.
- `HistoryView` (`git/history_view/`) pages 300 commits initially then `LATER_PAGE` at a time, computing lane graphs off-thread and embedding a `ReviewView` for the selected commit or two-commit compare range.

### Session Restore, Themes & Platform Integration
- `workbench/session.rs` autosaves `session-state.json` every 15s when `SessionState::autosave_key` changes and at quit, storing window frames in AppKit coordinates and content-addressed scrollback files.
- `settings/theme_watch.rs` watches `impulse_kit::theme::user_themes_dir()` for live `.toml` hot-reload; `settings/display_options.rs` tracks Increase Contrast, Reduce Motion, and OS light/dark appearance (macOS `NSWorkspace`/`NSUserDefaults` + `NSWindow.appearance`; Linux XDG Desktop Portal + GNOME `gsettings`).
- Platform-specific code sits behind `cfg(target_os = …)`: AppKit window/menu/notifications/Dock badge on macOS vs client-side decorations (`workbench/window_frame.rs`), titlebar menu button, `notify-send`, Unity LauncherEntry `gdbus` badge, and single-instance forwarding (`workbench/instance.rs`) on Linux.
- Bundled icons and fonts resolve via `settings/resources.rs` (`$IMPULSE_RESOURCES`, `../share/impulse`, `../Resources`, or repo root) and serve as `icons/<name>.svg` and `material/<file>.svg`.

### Headless Snapshots & Frame Timing
- Debug builds accept `--impulse-snapshot <dir>` (`debug_snapshot.rs`) to drive deterministic UI scenarios (`dump=`, `frames=`, `edit=`, `lsp=`, `preview-do=`, `review-…`), record reels (`record=start:<fps>` / `record=stop`), and verify cached views (`IMPULSE_SNAPSHOT_CHECK_KEPT=1` on macOS).
- `--features impulse-app/snapshot` enables GPUI `Window::render_to_image` on macOS and is compile-error-guarded out of release builds.
