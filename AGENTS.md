# AGENTS.md

Guidance for coding agents (Claude Code, Codex, opencode, Pi, Antigravity, and others) working in this repository. This is the single root guide (`CLAUDE.md` imports it via `@AGENTS.md`).

## What is Impulse?

Impulse is a terminal IDE for macOS and Linux: a GPU-rendered terminal emulator with Warp-style command blocks combined with a code editor, git review and history, and coding-agent support in a tabbed interface. It is all Rust: built on GPUI and GPUI Kit (Metal on macOS, Vulkan on Linux) from one codebase; terminal emulation is `alacritty_terminal`. Impulse never calls an AI service itself — it hosts the agent CLIs the user runs.

## Keeping this file current

Every feature or structural change checks this file (and `docs/architecture/`) in the same commit. When you add, remove, rename, or move a feature, crate, directory, script, setting, or key type, update what changed. Every type, file, function, and flag named here must exist in the code. Update `docs/` when user-facing behavior changes.

## Design & UI Rules

- **[DESIGN.md](DESIGN.md)** — visual language, colors, typography, layout proportions (`40px` titlebar, `40px` Activity Rail + `272px` default drawer, `28px` pane headers, `32px` unified bottom bar), component specs, and do's/don'ts.
- **[.agents/rules/ui-polish.md](.agents/rules/ui-polish.md)** — UI polish and visual verification rules.

## Workspace Architecture

Detailed crate internals live in:
- **[docs/architecture/impulse-app.md](docs/architecture/impulse-app.md)** — workbench chrome, GPUI caching invariants, terminal painting, editor/LSP, Review/History, Markdown preview, platforms, and headless snapshots.
- **[docs/architecture/core-crates.md](docs/architecture/core-crates.md)** — `impulse-kit`, `impulse-git`, `impulse-terminal`, `impulse-lsp` module layouts, git safety/trust invariants, and golden fixtures.
- **[docs/architecture/agents-and-protocol.md](docs/architecture/agents-and-protocol.md)** — `impulse-protocol`, `impulse-cli`, control socket, MCP server, hooks/plugins/extensions, agent messaging, lifecycle notifications, and subagents.

### Top-level layout

```
Cargo.toml                Workspace manifest ([workspace.package], [workspace.dependencies],
                          [workspace.lints], dev-app profile, [patch.crates-io] for vendor/gpui-kit)
VERSION                   Single source of truth for release version (managed by scripts/release.sh)
AGENTS.md / CLAUDE.md     Root agent guidance
DESIGN.md                 Visual design system specification
CHANGELOG.md              User-facing changes per release

impulse-app/src/          GPUI desktop app for macOS and Linux
  main.rs                 App entry point, Assets loader, window creation
  util.rs                 Shared app helpers (tabular_figures, path_name, trust/control helpers)
  debug_snapshot.rs       #[cfg(debug_assertions)] headless snapshot/smoke/frame-timing driver
  agents/                 Agent activity, checkpoints, composer, hooks, integration, messages/,
                          notify, process, requests, send, tasks, toolbelt, tracker, views
  control/                Control socket server (commands, review, server, window)
  editor/                 EditorTab + actions/brackets/diff/find/git/inlay/keys/links/minimap/
                          peek/vim/watch, lsp_hub, save_pipeline, workspace_edits, find_bar,
                          markdown_view, markdown_text, image_view, image_files, untitled
  git/                    RepositoryState, changes_panel, branch_manager, actions,
                          history_panel, history_actions, history_view/, review_view/,
                          workbench_review
  settings/               SettingsStore, settings_json, view/ (with theme_studio),
                          keybindings_view, kit_theme, theme_watch, display_options, fonts,
                          file_icons, base_rules, resources, badge, notification_sound,
                          update_check
  tasks/                  Worktree task lifecycle, cleanup, finish, sheet, sidebar/,
                          project_actions, project_setup, project_setup_model,
                          dependency_prompts
  terminal/               TerminalView (view/ with grid_paint), blocks, input_bar, find_bar,
                          glyphs, images, command_editor, command_history, quick_terminal,
                          shell_launch, bell, port_scan
  ui/                     palette, search_panel, problems_view, overlays, toasts, alert,
                          context_menu, links, component_gallery (#[cfg(debug_assertions)])
  workbench/              Workbench core, chrome/ (parts, widgets), panes, search, trust,
                          workspaces, workspace, session, close_flow, window_frame, menus,
                          commands, instance, tree_watch/, file_tree_actions

impulse-kit/src/          UI-independent pure logic + compiled-in resources/
  agents/                 State machine, hooks, installers, task messages, event log, subagents
  appearance/             chrome (ChromePalette + metrics), css_color, theme/ (39 built-in TOMLs)
  completion/             Shell completion specs and candidate scoring
  config/                 keybindings, menus, settings/, settings_schema
  editor/                 bracket_pairs, document_symbols, line_edits, linked_tags, minimap,
                          occurrences, save_command, sticky_scroll, text_file, word_completions
  fs/                     automount, directory_lister, file_tree, glob, path_labels, paths,
                          safe_fs, tree_expansion, trust, uri
  git/                    Repo-free git rules (commit_graph, diff_scope, diff_view, editor_marks,
                          ended_tasks, refs, task_overlap, task_registry, worktree_tasks, ...)
  history/                SQLite command history database
  mermaid/                Pure-Rust Mermaid parser, Sugiyama layout, theme-aware SVG renderer
  preview/                markdown_blocks, markdown_page, markdown_preview, markdown_theme,
                          svg_preview
  project/                .impulse/project.toml config, detector, compose_file, settings_file,
                          task_environment
  shell/                  Shell types, quoting, login shell, integration scripts, fish syntax check
  terminal/               key_encoder, kitty_keyboard, terminal_find, terminal_hints,
                          terminal_paths
  vim/                    Vim mode state machine (including Visual Block in block.rs)
  workbench/              accessible_text, child_process, close_risk, command_palette, dates,
                          fuzzy, grouped_order, hidden_text, layout_tree, listening_ports,
                          problems, project_replace, recent_workspaces, review_comments,
                          search_result, session, shell_parser, update_checker

impulse-git/src/          Git layer: vendored libgit2 1.9 reads + git CLI writes + safety snapshots
  read/                   branches, git_blame, history_query, ignored, left_out, log,
                          plain_index, raw, reader, repo_cache, snapshot, status
  diff/                   buffer_diff, hunks, language, patch, scoped_diff, word_diff
  write/                  change_move, cli, landing, operation_abort, operations, process, safety
  index/                  file_index, search, watcher
  path_validation.rs, types.rs

impulse-terminal/src/     alacritty_terminal backend, OSC 133/7/6973/9/777/99/1337/21337 &
                          Mode 2031 scanning, command blocks, scrollback search, kitty graphics
  backend/, osc_scanner/, graphics/ (store/, command, decode, placeholder), blocks, buffer,
  config, grid, history, left_behind, search, selection

impulse-lsp/src/          Executor-agnostic LSP client, JSON-RPC framing, TextEdit/WorkspaceEdit,
                          managed npm server installer
impulse-protocol/src/     Control-socket protocol, socket client, MCP server (`mcp/`),
                          agent tool answers (`agent_tools/`)
impulse-cli/src/          The `impulse` CLI binary (`open`, `edit`, `review`, `split`, `tab`,
                          `notify`, `status`, `checkpoint`, `tasks`, `turns`, `comments`,
                          `problems`, `blocks`, `unsaved`, `project`, `workspaces`, `editor`,
                          `hook`, `mcp`)

vendor/                   Committed fonts, lucide icons, highlight.js, and patched gpui-kit/
assets/                   Material file icons + icon-mapping.json, Impulse own SVGs, sounds, macos/
docs/                     User docs (`docs/*.md`, `docs/images/`), architecture (`docs/architecture/`),
                          active plans (`docs/plans/`), archived plans (`docs/plans/archive/`)
website/                  impulse-terminal.app site source + real-app reels (`website/assets/reels/`)
scripts/                  Build, release, packaging, vendoring, docs capture, smoke, frame timing
```

Dependency direction: `impulse-app` → {`impulse-kit`, `impulse-git`, `impulse-lsp`, `impulse-protocol`, `impulse-terminal`}; `impulse-lsp` → `impulse-kit`; `impulse-cli` → `impulse-protocol`. `impulse-git` and `impulse-terminal` depend on no other workspace crate. `impulse-kit` and `impulse-git` re-export their domain submodules at crate root (`impulse_kit::theme`, `impulse_git::operations`).

## Build & Development Commands

```bash
./scripts/build.sh --dev                     # debug build: target/debug/impulse-app + impulse CLI (with snapshot on macOS)
./scripts/build.sh                           # release packages in dist/ (package-linux.sh or package-macos.sh)
./scripts/build.sh --sign --notarize --dmg   # macOS: signed, notarized dist/Impulse.app + .dmg

cargo run -p impulse-app -- --cwd <folder> --open <file>
cargo build --profile dev-app -p impulse-app -p impulse-cli   # optimized dev build (uses impulse-dev data dir)
cargo build -p impulse-app -p impulse-cli --features impulse-app/snapshot   # macOS snapshot build

cargo test --workspace
cargo test -p impulse-terminal
cargo test -p impulse-kit
cargo test -p impulse-git
cargo test -p impulse-lsp
cargo test -p impulse-protocol -p impulse-cli
./scripts/check-macos.sh                     # type-check impulse-app for aarch64-apple-darwin from Linux
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

- Debug builds (`debug_assertions` on) use their own data/settings/socket directory (`impulse-dev`), so they run safely alongside an installed release.
- `.github/workflows/tests.yml` runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked` on Linux and macOS. Always format with `cargo fmt` (not `rustfmt` directly).

## Core Invariants & Key Patterns

1. **GPUI caching (`workbench/chrome/parts.rs`, `terminal/view/`):** Chrome parts and most panes are rendered `.cached()` (`ChromePart`, `parts::kept`). Every piece of state a cached view displays must reach it via `Workbench::follow`, an observer, or `cx.notify()`. Working rings paint on `RingLayer` via `parts::ring_place` so spinning never redraws chrome. `TerminalGrid` is cached separately from `TerminalView`, so control-only updates (input bar, composer, spinner) must call `TerminalView::notify_controls` instead of `cx.notify()`.
2. **Dialogs & focus:** Always open dialogs through `ui::overlays::open_dialog` and alerts through `ui::alert::Alert::show`, never GPUI Kit directly, so debug snapshots track overlays and `WindowExt::focus_under_dialogs` keeps keyboard focus inside open dialogs.
3. **Commands, keys, settings:** Every user command dispatches through `workbench::commands::RunCommand { id }` → `Workbench::run_command`. Every setting is declared once in `impulse_kit::settings`'s `settings!` macro + `settings::catalog()`, feeding the Settings tab and JSON schema validation.
4. **Git-only rule:** Talk only to git (libgit2 via `git2` for reads, `git` CLI via `impulse_git::cli` for writes) — never hosting CLIs/APIs (`gh`, `glab`, REST). Every destructive write takes a safety snapshot under `refs/impulse/` first. New git APIs use the real `git` CLI as the test oracle.
5. **Workspace trust:** Never run project-configured code unprompted in untrusted folders (LSP servers, formatters/commands on save, background fetch, project-config commands). Untrusted git CLI reads must use `cli::restricted_environment` (no hooks/filters/fsmonitor/lazy fetch/transports) and every git CLI call includes `cli::ALWAYS_ARGUMENTS` (`-c log.showSignature=false`). Read untrusted repo files via `impulse_kit::safe_fs` (no symlink traversal, size-capped).
6. **Golden-fixture parity:** `impulse-kit/tests/fixtures/` and `impulse-git/tests/fixtures/` pin core behavior. Never regenerate fixtures blindly from code output; if behavior changes intentionally, update the affected fixture explicitly in the same commit and explain why.
7. **Platforms:** One codebase; platform code sits behind `cfg(target_os = …)` and must pass `./scripts/check-macos.sh` from Linux.
8. **Error handling:** Library crates return descriptive `Result`s and never show UI. `impulse-app` logs non-fatal errors with `log` and surfaces user-facing failures via `ui::toasts::show` or `ui::alert`.
9. **Version:** `VERSION` is the single source of truth (`Cargo.toml`'s `[workspace.package]` inherits across all crates). Never version-bump by hand — use `scripts/release.sh`.

## Scripts

**Always use the existing scripts for their intended tasks — do not replicate their steps manually.**

- **`scripts/release.sh <version> [--push]`** — The ONLY way to release. Without `--push`, builds the full release for this platform and restores version files. With `--push` (macOS on `main`), bumps `VERSION`, root `Cargo.toml`, and `Cargo.lock`, commits `Release vX.Y.Z`, tags, pushes, and creates the GitHub release (which triggers `.github/workflows/release-linux.yml`). Never run `gh release create`, `git tag`, or manual version edits.
- **`scripts/build.sh [--dev] [--sign] [--notarize] [--dmg]`** — Builds debug binaries (`--dev`) or platform release packages.
- **`scripts/package-linux.sh [--no-build]`** — Builds `.tar.gz`, `.deb`, and Arch `.pkg.tar.zst` packages into `dist/`.
- **`scripts/package-macos.sh [--sign] [--notarize] [--dmg] [--no-build]`** — Bundles `dist/Impulse.app` (and signed/notarized `.dmg`).
- **`scripts/check-macos.sh [cargo check args…]`** — Type-checks `impulse-app` for `aarch64-apple-darwin` from Linux (requires `rustup target add aarch64-apple-darwin`).
- **`scripts/smoke/run.py [name-prefix…]`** — Runs headless smoke scenarios (`scripts/smoke/scenarios.py`) against the debug build (requires `./scripts/build.sh --dev`; `node` for opencode/pi/agy stand-in agents).
- **`scripts/frames.sh <folder> <action>…`** — Measures frame times in headless snapshot mode (`--profile dev-app --features impulse-app/snapshot`).
- **`scripts/docs/capture.py [name-prefix…]`** — Regenerates `docs/images/` screenshots from the debug build inside a mock project (`scripts/docs/make_demo.py`, `scripts/docs/shots.py`).
- **`scripts/docs/reels.py [name-prefix…]`** — Regenerates `website/assets/reels/*.{mp4,webm,png}` on macOS with `ffmpeg`.
- **`scripts/build-site.py [--serve] [--check]`** — Builds impulse-terminal.app into `website/_site/` and verifies all docs links, anchors, and media (`pip install -r website/requirements.txt`).
- **`scripts/vendor-lucide.sh`** / **`scripts/vendor-highlight.sh`** — Refresh pinned Lucide icons (`vendor/lucide/`) and website highlight.js (`vendor/highlight/`). Impulse-only SVGs live in `assets/icons/impulse/` (`OWN_ICONS` in `impulse-app/src/settings/resources.rs`).
- **`scripts/generate-icon-mapping.py <upstream-json> <output-json>`** — Regenerates `assets/icons/material/icon-mapping.json`.
- **`scripts/sounds/make-notification-sound.py [output-dir]`** — Deterministically synthesizes `assets/sounds/{ack,two-tone,chime}.wav`.

## Commits

One change per commit, message `Area: what changed` in a sentence (e.g., `Sidebar: a repository's header collapses its workspaces`), with the why in the body when non-obvious. Release commits are `Release vX.Y.Z`, made only by `scripts/release.sh`.

## History

Impulse began as a Rust + GTK4 app (`v0.29.0`, from which the golden fixtures were generated), was rewritten Mac-first in Swift through `0.36`, and was rewritten in Rust on GPUI for macOS and Linux in October 2026. For Swift-era reference behavior, inspect `impulse-macos/` at the commit before its removal (`git log --diff-filter=D -- impulse-macos/Package.swift`).
