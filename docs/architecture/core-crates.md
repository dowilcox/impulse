# Core Crates Architecture (`impulse-kit`, `impulse-git`, `impulse-terminal`, `impulse-lsp`)

## `impulse-kit`

Pure logic with no UI or platform frameworks, testable on any OS, plus compiled-in assets in `impulse-kit/resources/` (`themes/`, `shell-integration/`, `agents/opencode-plugin/`, `agents/pi-extension/`). All domain modules are re-exported at the crate root in `impulse-kit/src/lib.rs`.

| Subdirectory | Contents |
|---|---|
| `agents/` | `state_machine/` (agent states & hook transitions), `hook_events`, `hook_installer`, `mcp_installer`, `jsonc_edit`, `foundation_json`, `task_messages` (`Mailbox`, `WaitGraph`, `Allowances`, `SavedReply`), `task_requests`, `event_log` (`AgentEventLog`, `FollowerEventMask`, DAG cycle checks, `SavedLastTurn`), `counts` (`AgentCounts`), `cleared_replies`, `subagents` |
| `appearance/` | `chrome` (`ChromePalette`, `metrics`: `PANE_HEADER_HEIGHT = 28.0`, `ACTIVITY_RAIL_WIDTH = 40.0`, `DEFAULT_SIDEBAR_WIDTH = 272.0`), `css_color`, `theme/` (39 built-in TOML themes + user theme loader + `ResolvedTheme`) |
| `completion/` | Shell subcommand/option/branch/script completion specs and scoring |
| `config/` | `keybindings` (macOS/Linux defaults, shell chord rules), `menus`, `settings/` (`settings!` macro, `Settings::merged`, `catalog()`, `json_schema()`), `settings_schema` |
| `editor/` | `bracket_pairs`, `document_symbols` (`OutlineSymbol` enclosing chains), `line_edits`, `linked_tags`, `minimap`, `occurrences` (canonical `word_at`), `save_command`, `sticky_scroll`, `text_file` (UTF-8, BOM, size limits), `word_completions` |
| `fs/` | `automount` (`/net` & `/Network` avoidance), `directory_lister`, `file_tree` (patches), `glob`, `path_labels` (shortest unique trailing prefixes), `paths` (`AppPaths`, `impulse-dev` in debug), `safe_fs` (no-symlink bounded reads/writes), `tree_expansion`, `trust` (`WorkspaceTrust`), `uri` |
| `git/` | Repo-free git logic: `command_inspector`, `commit_graph`, `conflict_prompt`, `diff_scope`, `diff_view`, `editor_marks`, `ended_tasks`, `refs` (`RemoteWebUrl`), `server_message`, `task_overlap`, `task_registry`, `worktree_tasks` |
| `history/` | SQLite command history (`history.sqlite3`) |
| `mermaid/` | Pure-Rust Mermaid parser, Sugiyama layout, and theme-aware SVG renderer (`flowchart`/`graph`, `sequenceDiagram`, `stateDiagram`, `classDiagram`, `erDiagram`, `pie`, `gantt`) |
| `preview/` | `markdown_blocks` (comrak with `r#unsafe = false`, plus `parse_message`), `markdown_page` (flattened rows & selection), `markdown_preview` (`MAX_MARKDOWN_SIZE`, `is_previewable_file`, `run_command`), `markdown_theme`, `svg_preview` |
| `project/` | `.impulse/project.toml` + `.git/impulse/project.toml` (`config`), `ProjectTrust`, `detector`, `compose_file`, `settings_file`, `task_environment`, `dependency_changes` |
| `shell/` | Shell types, `quoting` (bash/zsh/fish), `login` shell environment, `integration` (compiled-in `{bash,zsh,fish}.sh`), `syntax` (`fish --no-execute`) |
| `terminal/` | `key_encoder`, `kitty_keyboard`, `terminal_find`, `terminal_hints`, `terminal_paths` |
| `vim/` | Vim state machine (`mod.rs`, `block.rs` Visual Block, `tests.rs`) |
| `workbench/` | `accessible_text`, `child_process`, `close_risk`, `command_palette`, `dates`, `fuzzy`, `grouped_order`, `hidden_text`, `layout_tree` (`PaneDropZone`, `applying_drop`), `listening_ports`, `problems`, `project_replace`, `recent_workspaces`, `review_comments`, `search_result`, `session`, `shell_parser`, `update_checker` |

## `impulse-git`

Libgit2 (`git2` with vendored libgit2 1.9, **no** HTTPS/SSH transports and no OpenSSL) for reads; user's `git` CLI for writes. All submodules are re-exported at the crate root in `impulse-git/src/lib.rs`.

| Subdirectory | Contents |
|---|---|
| `read/` | `branches`, `git_blame`, `history_query` (`HistoryQuery`), `ignored`, `left_out` (sparse-checkout awareness), `log`, `plain_index` (sparse/split index fallback), `raw`, `reader` (`RepoReader` single-walk status+snapshot), `repo_cache`, `snapshot`, `status` |
| `diff/` | `buffer_diff`, `hunks` (`DiffHunk`, `DiffLine`, `WordSpan`), `language`, `patch`, `scoped_diff` (`diffs_in_scope`, `file_diff`, `FileDiff::whole_file_only`), `word_diff` |
| `write/` | `change_move`, `cli` (`ALWAYS_ARGUMENTS`, `restricted_environment`), `landing` (`merge_and_push`, `merge_locally`, `delete_landed_branch`), `operation_abort` (`impulse-operation.json` fallback), `operations`, `process`, `safety` (`refs/impulse/` snapshots) |
| `index/` | `file_index`, `search` (parallel streamed search with `StopOnDrop`), `watcher` (`RepoWatcher`) |

Integration tests live in one consolidated harness at `impulse-git/tests/integration/main.rs` (plus `impulse-git/tests/performance.rs` for `#[ignore]` large-repo benchmarks).

## `impulse-terminal`

Wraps `alacritty_terminal` for VT emulation, PTY lifecycle, damage tracking, selection, scrollback search, command-block tracking, and kitty graphics decoding.

- `backend/` (`mod.rs`, `tests.rs`): `TerminalBackend`, `ShellProcess` (serialized `SPAWNING`, exit status reporting via `exit_code_after_end`), `OutputPipeline` (pre-lock OSC/APC scan, `Replies` answered directly on the reader thread, `InputModeWatch` termios password detection, `SCROLLBACK_HEADROOM` trimming), `ConfiguredColors` + OKLCH minimum contrast, DEC Mode 2031 color-scheme reporting (`CSI ? 2031 h/l`, `CSI ? 996 n`, `CSI ? 2031 $ p`, live `CSI ? 997 ; 1|2 n`).
- `osc_scanner/` (`mod.rs`, `tests.rs`): OSC 133/7/6973/9/777/99/1337/21337 scanner with `IMPULSE_SHELL_NONCE` validation and `MAX_OSC_LEN` drop guard; kitty graphics APC framing and image-clearing CSI tracking.
- `graphics/` (`store/`, `command.rs`, `decode.rs`, `placeholder.rs`): `ImageStore` with row-anchored direct placements, virtual placements, Unicode placeholders, and off-reader-thread PNG/zlib decoding.
- `blocks.rs`, `buffer.rs` (binary grid snapshot `FIXED_HEADER_SIZE`/`CELL_STRIDE`), `config.rs`, `grid.rs`, `history.rs`, `left_behind.rs` (continues stopped jobs left in a closing session), `search.rs` (chunked `SearchJob` anchored by `Rows`/`GridChanges::epoch`), `selection.rs`.

Integration tests are consolidated in `impulse-terminal/tests/integration/main.rs`.

## `impulse-lsp`

Executor-agnostic LSP client with hand-rolled `Content-Length` framing (`framing.rs`), per-method request timeouts + `$/cancelRequest` (`client.rs`), root detection and `lsp.json` config (`config.rs`, `registry.rs`), minimal diff/UTF-16 edits (`edits.rs`, `workspace_edit.rs`), completion/signature helpers (`completion.rs`, `signature.rs`), and managed npm web-LSP installer (`managed.rs`).

## Golden Fixtures

- `impulse-kit/tests/fixtures/` — tested by `fixture_parity.rs` and `workbench_parity.rs` (themes, Markdown colors, shell parser, palette items, file-tree patches, glob, close risk).
- `impulse-git/tests/fixtures/` — tested by `integration/fixture_parity.rs` (`branches.json`, `status_all.json`, `status_root_dir.json`).
- Never regenerate fixtures blindly from code output. Update explicitly only when behavior changes intentionally.
