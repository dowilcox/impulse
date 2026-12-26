# AGENTS.md

Guidance for coding agents (Claude Code, Codex, opencode, Pi and the rest) working in this repository. This is the one guide: `CLAUDE.md` only imports it (`@AGENTS.md`), so edit this file, never that one.

## What is Impulse?

Impulse is a terminal IDE for macOS and Linux: a terminal emulator with Warp-style command blocks combined with a code editor, git review and history, and coding-agent support in a tabbed interface. It is all Rust: the app is built on GPUI and GPUI Kit (Metal on macOS, Vulkan on Linux) from one codebase that works the same on both platforms; terminal emulation is `alacritty_terminal`.

## Keeping this file current

Every feature change checks this file in the same commit. When you add, remove, rename or move a feature, target, directory, script, file format, setting mechanism, crate or key type, re-read the sections it touches (the architecture tree, Key patterns, Scripts, build commands) and fix whatever is now wrong or missing. Every type, file, function and flag named here must exist in the code, so grep this file for anything you rename or delete. Update `docs/` when user-facing behavior changes.

## Architecture

```
impulse-terminal/         terminal emulation (alacritty_terminal),
                          OSC scanning (133 marks, 7 cwd, 6973 command
                          metadata, 9/777/99 notifications, 9;4 progress,
                          1337 attention, 21337 status), DEC private mode 2031
                          color-scheme reporting (CSI ? 2031 h/l, CSI ? 996 n
                          query, CSI ? 2031 $ p DECRQM, live CSI ? 997 ; 1|2 n
                          notifications on set_colors polarity change), command
                          blocks, history; images by the kitty graphics protocol
                          (graphics/: APC commands, ImageStore with direct
                          placements anchored to rows like blocks and
                          virtual ones, Unicode placeholders, decoding off
                          the reader thread)
impulse-kit/              pure logic (no UI, testable on any OS), its
                          built-in files in resources/ (themes/,
                          shell-integration/, agents/opencode-plugin/,
                          agents/pi-extension/),
                          compiled in: glob, close risk, shell parser, themes, file URIs
                          and language ids revived from v0.29.0;
                          ChromePalette, TextFile, WorkspaceTrust, AppPaths,
                          safe_fs (reads and writes inside a folder that
                          follow no symlink, reads with a size limit),
                          automount (a path under /net or /Network, by
                          name and through its symlinks, never looked up),
                          hidden_text (direction overrides and invisible
                          characters written out, as Review shows them),
                          Settings + the settings catalog (settings.json,
                          settings::catalog's SettingItems; its
                          schema checked by settings_schema),
                          path_labels (shortest unique trailing parent
                          prefixes for duplicate editor tab basenames),
                          project_replace (literal, whole-word and regex
                          match spans, previews and selective replace),
                          keybindings (Mac and Linux defaults), KeyEncoder
                          (key_encoder), Monaco's line commands, LayoutTree
                          (including PaneDropZone, drop_zone and
                          applying_drop for pane drag-and-drop),
                          document_symbols (OutlineSymbol with full
                          enclosing ranges, enclosing_chain and siblings_at
                          for editor breadcrumbs),
                          palette + fuzzy matching, file tree patches,
                          previews (comrak; markdown_blocks for the native
                          preview, markdown_page: the same flattened
                          into rows and texts, with what selecting copies,
                          and mermaid/: pure-Rust Mermaid parser, Sugiyama
                          layout and theme-aware SVG renderer for flowchart/
                          graph, sequenceDiagram, stateDiagram, classDiagram,
                          erDiagram, pie and gantt),
                          Monaco/Markdown theme colors,
                          dates (History's and the palette's h: "2d ago",
                          and "Oct 5, 2026 at 3:27 PM"), tree_expansion (the file tree's open
                          folders per project, file-tree-expanded.json),
                          problems, review comments, update checker, shell
                          (types, quoting, login shell, integration,
                          syntax: fish --no-execute before a command is
                          sent),
                          completion, command history (SQLite), kitty
                          keyboard, terminal hints/paths/find,
                          ChildProcess, SessionState (session-state.json +
                          scrollback files), project config + settings file +
                          task environment + detector, task registry,
                          worktree tasks and the archived ones
                          (git::ended_tasks), commit graph, git helpers (the
                          editor's change marks and conflict blocks:
                          git/editor_marks.rs), agent
                          state machine, messages between agents
                          (agents::task_messages: Mailbox with preserved
                          State::Delivered lifecycle notes, WaitGraph,
                          Allowances, typing), agent lifecycle event log
                          (agents::event_log: 500-event AgentEventLog,
                          AgentEventKind, FollowerEventMask,
                          would_create_follower_cycle DAG check over
                          followers ∪ WaitGraph, SavedLastTurn
                          last-turn.json persistence), what needs the user
                          (agents::counts: AgentCounts), saved replies hidden by
                          Clear (agents::cleared_replies), subagents (agents::subagents:
                          Claude Code's, from its hooks, and their
                          clashing edits), hook events + installers
                          (including Claude Code PermissionRequest and
                          SessionEnd), MCP
                          installer, JSONC edits and task policy/briefs
                          ported; Vim mode's state machine (vim/: modes
                          including Visual Block in vim/block.rs,
                          counts, motions, operators, text objects,
                          registers, `.`, search as you type, marks,
                          macros, `:` commands); tested
                          against the golden fixtures in tests/fixtures/
impulse-git/              git: libgit2 (git2,
                          vendored 1.9.7, no network transports) for reads,
                          the git CLI for writes, safety snapshots, task
                          landing, change moves, operation abort, search
                          (read on several threads, streamed in order,
                          ended by a search::StopOnDrop; SearchOptions with
                          case, whole-word, regex, and self-contained
                          include/exclude globs),
                          watcher; checked against the golden fixtures in
                          tests/fixtures/
impulse-protocol/         control-socket messages (the same bytes the
                          Swift app spoke, so `impulse` tools and agents'
                          configs from before keep working), the
                          socket client, the MCP server and tool catalog,
                          and the agents' tool answers (TaskListing, …)
impulse-cli/              the `impulse` command-line tool (in the Mac
                          bundle's Contents/Resources/bin, beside the app in
                          the Linux packages): open, edit (waits for the
                          tab to close), review, split, tab, notify, status,
                          checkpoint, tasks, turns, comments, problems,
                          blocks, unsaved, project, workspaces, editor,
                          hook, mcp
impulse-lsp/              the language-server client
                          (no UI, any executor), LSPConfig (lsp.json, root
                          detection), TextEditApplier and WorkspaceEdit,
                          managed (npm-installed servers); its
                          e2e test runs rust-analyzer when installed
impulse-app/              the app on GPUI + GPUI Kit for
                          macOS and Linux: workspaces (folder + Scratch)
                          with tabs of split panes (LayoutTree, draggable
                          dividers, 24pt per-pane headers controlled by
                          pane_headers, drag-to-rearrange splits via
                          DraggedPane and drop zones, extract-to-tab on the
                          titlebar tab strip, zoom; preview tabs from a
                          single click in the file tree, pinned tabs, tabs
                          dragged to reorder, the tab context menu), commands as one RunCommand
                          action bound from impulse_kit::keybindings,
                          workbench chrome (the titlebar with full-bleed
                          drag_region, tab overflow fades/menu and duplicate
                          basename disambiguation, workspace rows
                          with their chips, the status bar's items:
                          status_item and interactive editor dropdowns for
                          indentation, line endings and language mode,
                          each part a view kept as drawn:
                          workbench_chrome/parts.rs, with
                          Workbench::follow_terminal scoping terminal
                          chrome refreshes to Titlebar/Workspaces and
                          paint_ring_in / spinner avoiding per-frame path
                          passes via PaintQuad + rotated SVG atlas sprites;
                          the 40px far-left Activity Rail
                          (Workbench::activity_rail, positional shortcuts
                          Ctrl+1..6 on Linux / Alt+Cmd+1..6 on macOS via
                          Fixed::SidebarPanel and SelectSidebarPanel) switching
                          dedicated 272px drawers (Workspaces accordion +
                          Activity Scope drawer in task_sidebar.rs, Files drawer
                          with filter & context footer, Git Changes drawer, Git
                          History drawer in history_panel.rs with live
                          HistoryQuery filter & commit Review opening, Project
                          Search drawer with All-workspaces scope);
                          the sidebar's edge dragged: SidebarDrag), listening ports (port_scan.rs over
                          impulse_kit::listening_ports: /proc on Linux,
                          libproc on macOS), the terminal (the login shell
                          with integration, shell_launch.rs: its startup
                          files, and the fallback control socket, in a
                          fresh 0700 folder of the run's own),
                          its own painted grid (each glyph painted at its
                          cell, from one
                          shaped row: ShapedRow; underlines per cell
                          span; box-drawing and block
                          characters drawn as PaintQuad shapes, terminal_glyphs.rs;
                          the shell's blank padding between blocks collapsed
                          to a gap by RowLayout; images programs show,
                          terminal_images.rs: placeholder cells and direct
                          placements painted from GPU textures, and an
                          image path previewed while ⌘ is held),
                          keys (the kitty keyboard
                          protocol once a program pushes its flags,
                          impulse_kit::kitty_keyboard; Option as Meta by
                          the side held on the Mac), input methods,
                          selection, mouse reporting,
                          settings.json (SettingsStore, watched and merged;
                          checked against its schema in an editor tab by
                          settings_json.rs over impulse_kit::settings_schema;
                          Workbench::settings_banner while it doesn't
                          load), Increase Contrast, Reduce Motion and OS
                          light/dark appearance (display_options.rs:
                          IncreaseContrast, SystemAppearance and
                          reduce_motion() from macOS
                          NSWorkspace/NSUserDefaults or Linux XDG
                          Desktop Portal org.freedesktop.appearance
                          color-scheme & contrast with GNOME gsettings fallback,
                          followed while running; sync_window_appearance aligns
                          macOS NSWindow.appearance with the active theme;
                          screen_reader_active gates kept() de-caching and
                          terminal AccessibleText on Linux
                          org.a11y.Status.ScreenReaderEnabled),
                          custom theme hot-reload (theme_watch.rs:
                          ThemeGeneration watching
                          impulse_kit::theme::user_themes_dir(), including
                          deferred creation, for live .toml reload across
                          Workbench, SettingsView and QuickTerminalView), screen readers through
                          GPUI's AccessKit tree (roles and labels on
                          buttons, tabs, rows and tree items; the terminal's
                          screen text while assistive technology is
                          attached),
                          session restore (session.rs, with an agent's resume command
                          typed into its terminal's bar, each window's frame
                          in AppKit's coordinates (frame_string, saved_bounds)
                          and the front window: autosave every 15 s
                          when the structure changed, and at quit; a
                          restored terminal shows its old output down to
                          the "restored" rule before its first command),
                          Reopen Closed Tab and the close's Undo toast
                          bringing back a tab, pane (into the tab it left)
                          or workspace as it was, scrollback included
                          (session::session_tab / session_workspace,
                          Workbench::reopen), the
                          control socket for `impulse` (control_server.rs,
                          control_commands.rs; Linux keeps it in
                          $XDG_RUNTIME_DIR; control_window.rs: the
                          window's workspaces opened and closed for
                          agents as agent_workspaces says
                          (Workspace::opened_by_agent), terminals they
                          open in the background with the command typed
                          or run as agent_terminal_commands says
                          (TerminalView::opened_by), and the editor last
                          shown, Workspace::viewed_editor, for
                          get_editor_context), Review (review_view.rs:
                          scopes, unified and split diffs with word-level
                          changes and syntax colors (review_view/syntax.rs:
                          each side through GPUI Kit's tree-sitter
                          highlighter), in-diff Find via FindBar
                          (review_view/find.rs), stage/unstage/revert of files,
                          hunks and selected lines (review_view/selection.rs:
                          gutter click, Shift extends, ⌘C, Esc, the line menu),
                          viewed marks, the j/k/n/p/s/u/x/v/c/o/t keys and
                          ⌘Y ⇧⌘Y ⌥⌘Z; the scope and context menus in the
                          header, Edit Diff and Open on each file
                          (ReviewEvent::OpenDiff, ShowChanges handled by
                          Workbench::review_event); the resizable and
                          toggleable navigator in review_view/navigator.rs:
                          filter, viewed bar, files by folder; the snapshot's
                          review-… actions through ReviewView::debug_action;
                          review comments in review_view/comments.rs, spanning
                          a selection: the composer from a line's +, a hunk's
                          Comment or c, comments under their lines and outdated
                          ones on top, edit, delete, an agent's resolution with
                          Accept and Reopen, prominent Send/Copy header pill
                          and Copy as Prompt, kept by
                          impulse_kit::review_comments::CommentStore in the
                          data directory's review/<digest>.json), Problems
                          (problems_view.rs: ProblemStore with every
                          server's diagnostics, the tab by file with
                          severity toggles and a filter, its rows made again
                          when they change, a burst of reports shown in one
                          go, the status bar's counts), `impulse review|comments|problems`
                          (control_review.rs), History (history_view.rs: the lane graph,
                          ref chips, paging, Current branch / All branches,
                          the filter with author:, path:, since: and until:
                          and its presets, unpushed and unpulled marks, the
                          fork point, refs refreshed in place, two-commit
                          range compare via Shift-click or context menu with
                          a compare banner, the commit's
                          details over its Review list; history_view/menu.rs:
                          the commit's and each ref's menus, carried out by
                          history_actions.rs), right-click menus and
                          dropdowns (context_menu.rs: each described once,
                          MenuSpec; NSMenus through GPUI Kit's NativeMenu
                          on macOS, Ctrl-click opening a right-click menu
                          and a button's dropdown below it; PopupMenu
                          elsewhere), command palette and quick open
                          (palette.rs: modes by prefix including Mode::Themes /
                          `theme:` with ThemePreviewState live preview and
                          commit_theme_preview, plus toggle_light_dark; recents in
                          palette-recent-commands.json in the data
                          directory), Markdown preview (markdown_view.rs:
                          MarkdownPreview, a view of its own drawing the
                          rows of impulse_kit::markdown_page on screen,
                          selected as one document, native Mermaid diagram
                          rendering via impulse_kit::mermaid with background
                          caching by `(source, MermaidTheme)` and Source
                          toggle/fallback, Run on shell blocks as
                          Workbench::run_from_preview; markdown_text.rs:
                          its text, inline code at its own size) and SVG
                          preview (sanitized by impulse_kit::svg_preview)
                          in or beside the editor (Workbench::editor_pane,
                          with EditorTab::preview_ratio and a draggable
                          divider),
                          Settings and Keyboard Shortcuts tabs
                          (settings_view.rs with the Appearance studio: Manual /
                          Follow System appearance_mode, Dark/Light target slot
                          cards, syntax specimen card, filterable swatch pill
                          grid, Open Themes Folder and Reload Themes;
                          keybindings_view.rs with left
                          category sidebar and modified/conflict filters;
                          shortcut overrides rebind live through
                          commands::rebind_on_change), git
                          (repository_state.rs: RepositoryState per
                          repository root via RepositoryStore, refreshed by
                          impulse_git's RepoWatcher (RepositoryEvent::FilesChanged
                          for each change it sees, which a Review follows)
                          and after every action,
                          operations serialized with safety snapshots, CLI
                          reads through RepositoryState::read_git, restricted
                          in untrusted folders; changes_panel.rs: the Changes
                          panel (a GPUI list of ChangeItems) and commit composer, rows opening Review,
                          the list's keys (Show Changes focuses it, the
                          first row selected) and Move to New Task for one
                          file (TaskSheet::move_paths);
                          git_actions.rs: GitActions/GitPrompts and the git
                          commands (Switch Branch is the palette's b:); branch_manager.rs:
                          Manage Branches, with merge, rebase, delete
                          (Undo), rename and publish; file_icons.rs:
                          material icons from icon-mapping.json, served as
                          material/<file>.svg), the terminal input bar
                          (terminal_input_bar.rs over command_editor.rs:
                          SF Mono on macOS; adaptive chips controlled by
                          terminal_input_chips (divergent/all/hidden) with
                          inline history button when collapsed, shell
                          colors, ghost suggestions, Tab menu, commands
                          fish can't parse kept in the bar with its error
                          and Run with bash (run_checked), long text
                          scrolled by the wheel,
                          history from command_history.rs, which shares
                          history.sqlite3 and backs the palette's h:
                          mode, Import Shell History and Clear Command
                          History), find (terminal_find_bar.rs over the find bar
                          terminals and editors share, find_bar.rs: FindBar and
                          its FindHost backend; the count and a far first
                          match come from a SearchJob in the background,
                          TerminalView::follow_search), and
                          block commands, the ⋯ and right-click menus
                          (terminal_blocks::BlockMenu), programs' progress
                          and status on tabs and workspace rows
                          (TerminalView::progress, SessionStatus), hints
                          and links (web and mailto
                          links open, a mailto with its address alone,
                          file: ones in the editor, any other scheme asks
                          first: open_link over links.rs, the policy GPUI
                          Kit's text views also follow, so links in a
                          language server's popovers too)
                          (terminal_blocks.rs, reached through
                          TerminalView::perform_block_command), the sticky
                          block header (Frame::paint_sticky_header), the
                          Search panel
                          (search_panel.rs: file-grouped virtualized tree with
                          match highlights, case/whole-word/regex toggles,
                          collapsible include/exclude glob filters, keyboard
                          navigation and per-file/match dismissal; its
                          SearchResults the palette's % takes too;
                          workbench_search.rs opens results and runs selective
                          Replace All with Undo, reloading clean editors with
                          EditorTab::reload_from_disk),
                          tasks (tasks.rs: registry, identity, trust, prep,
                          open_task_workspace_with_focus for background agent
                          tasks; task_sheet.rs New Task, with CommandEditor
                          Brief, @file mentions, default_task_agent and
                          last-task-agent.json; task_finish.rs Finish Task,
                          including open_finish_task_in_background,
                          background_run and start_finish_in_background;
                          task_cleanup.rs Archive/Undo;
                          task_sidebar.rs repository groups (collapsed by
                          their header: collapsed_repositories), Ready to
                          finish, merged and overlap chips), project settings
                          (project_setup.rs: the Project Setup tab,
                          Surface::ProjectSetup, over
                          project_setup_model.rs; project_actions.rs: the
                          palette's a: actions, Edit Project Actions;
                          dependency_prompts.rs: [on_change] and check
                          offers on RepositoryEvent::HeadMoved), the Quick
                          Terminal
                          (quick_terminal.rs: a pop-up
                          window over a TerminalView with no_bar, its
                          shortcut registered with global-hotkey),
                          one app per user (instance.rs: a second launch
                          on Linux hands its folder, files and commands to
                          the first over $XDG_RUNTIME_DIR/impulse/instance.sock,
                          in a folder only the user can open, both ends
                          checking the peer is the same user;
                          macOS's open-URLs), Use Impulse as $EDITOR (EDITOR/VISUAL set to
                          `impulse edit` by control_server::terminal_env),
                          the file tree following the disk (tree_watch.rs:
                          every listed folder watched on its own, by the
                          tree_watch::folder_watch::FolderWatch that
                          editor_watch.rs uses too: one watcher, its set of
                          folders changed in one go off the main thread;
                          listed again in the background when its entries
                          change; its rows in tree_watch/file_tree.rs:
                          FileTree, kept until a listing, the open folders
                          or the root change, only folders on show listed; a .git coming or
                          going makes RepositoryStore::forget_roots look for
                          each folder's repository again; the open folders
                          remembered per project, Workspace::save_expanded),
                          the file tree's keys (Workbench::tree_key over
                          tree_focus and tree_selection) and context menu
                          (file_tree_actions.rs: new file and folder, open
                          to the side, mention in an agent, history,
                          reveal, copy paths, git actions, rename, Trash
                          with Undo on Linux; drag
                          and drop moving project items and copying ones
                          from outside, Workbench::tree_drop),
                          close_flow.rs (asking before closing a pane,
                          tab, workspace or window, or quitting: a pinned
                          tab, Save, Don't Save or Cancel for each unsaved
                          editor, then running terminal work from
                          impulse_kit::close_risk; quitting asks once about
                          every window's unsaved documents and running work;
                          closing the last window saves the session and quits),
                          update_check.rs (a newer release, once a day,
                          by impulse_kit::update_checker with curl, as
                          "Update x.y.z" in the status bar),
                          background fetch (repository_state.rs:
                          start_auto_fetch, git_auto_fetch_minutes,
                          trusted repositories with an upstream),
                          New File and Install Language Servers
                          (untitled.rs: an untitled EditorTab saved with
                          the system's save dialog, or a typed path where
                          Linux has no portal),
                          menus (menus.rs from impulse_kit::menus: the
                          macOS menu bar, the Linux titlebar menu button,
                          the fixed items' actions and keys), the Linux
                          window frame (window_frame.rs: client-side
                          decorations, the titlebar's empty stretch moving
                          and zooming the window, minimize, maximize and
                          close at its right end, its edges and corners
                          resizing it: window_frame::resize_edges; what the
                          window shows without the frame's shadow:
                          window_frame::visible, for sizes and places instead
                          of viewport_size; click-through shadow margins via
                          GPUI Kit's Window::set_input_region on Wayland and
                          window_frame::InputShapeCache X11 SHAPE SK::INPUT),
                          alert.rs (alert sheets in AppKit's NSAlert
                          layout: 260 wide, stacked pill buttons, an accessory, fields
                          and checkboxes; trust prompts, confirmations,
                          unsaved changes, git errors, name and tag
                          prompts), overlays.rs (every dialog opens there:
                          hung from the titlebar as a sheet, not dimming
                          the window on macOS, and debug builds report
                          where it is; the palette,
                          the Agents menu and toasts carry the same probe,
                          and overlays::frame_start forgets one closed
                          since the last frame), toasts.rs (positioned per
                          toast_position, default top-right below the titlebar
                          with hover-to-pause on auto-dismiss, up to three,
                          ChromeButton actions),
                          workbench_workspaces.rs (recent folders in
                          recent-workspaces.json via
                          impulse_kit::recent_workspaces, Rename Workspace,
                          Scratch Workspace: Workbench::show_scratch,
                          Workbench::text_prompt for one-field dialogs),
                          agents (agent_tracker.rs: AgentTracker in each
                          TerminalView, found from the foreground process by
                          agent_process.rs and from `impulse hook`, driving
                          AgentStateMachine and the attention dots;
                          agent_views.rs: tab glyphs, a workspace row's agent
                          chips, Review Last Agent Turn, Next Agent, Review
                          Next Agent Request;
                          agent_requests.rs: window-scoped AgentRequestQueue
                          for non-modal agent approvals (NewTask, ArchiveTask,
                          SendMessage, OpenWorkspace, CloseWorkspace) plus
                          live FinishReady items from TaskFinishView,
                          controlled by agent_request_prompts (inbox/modal),
                          with automatic disconnect pruning and actionable
                          toasts, none for a request whose row is on show
                          (toast_unless_listed);
                          agent_activity/: Agent Activity, one per window, and
                          the titlebar's Agents menu, two AgentActivityViews
                          (Mode::Full, Mode::Menu) over the same rows:
                          place.rs (ActivityPlace: over the content of
                          whichever workspace is on show, or pinned as
                          Surface::AgentActivity in a split or tab; what it
                          puts back when it closes; the Agents button and
                          its menu, placed under it by menu_place, and
                          the button after it, activity_button, which runs
                          agent_activity),
                          snapshot.rs (reads the workbench into Facts, outside
                          render, with ActivityCache), rows.rs (pure: list()
                          makes the Rows, Needs You first and listed once,
                          then each repository's agents with subagents and
                          waits under them, then messages; each Row's
                          RowActions), model.rs (diff_hunks for
                          ListState::splice, messages), render.rs
                          (ActivityContent, the cached list, with
                          ActivityRings and ActivityScrollbar as sibling
                          overlays so spinners and scrolling never redraw it;
                          ActivityBar), detail.rs (ActivityDetail beside the
                          list, or in its place when narrow: what the agent
                          asks or its last message, its turn's files,
                          messages and facts; no terminal output, so Answer
                          goes to the terminal: Act::Answer; a GPUI list of
                          Pieces, so a long message costs what's on
                          screen), prose.rs
                          (Prose: what agents wrote as formatted Markdown
                          from markdown_blocks::parse_message, parsed when
                          it changes; HTML as the text that was typed,
                          hidden characters written out, pictures as their
                          descriptions, links by links::open; rows' previews
                          of the same text by agent_messages::markdown_preview,
                          from the start of it: markdown_blocks::message_text),
                          overlaps.rs (files other workspaces change too);
                          agent_hooks.rs: hook,
                          status, notify, turns, blocks and review requests
                          and the hook replies; agent_checkpoints.rs: turns
                          under refs/impulse/checkpoints/, saved in the
                          session file as agent_turns (SavedTurn);
                          agent_integration.rs: the two-column Agent
                          Integration dialog (background PATH detection via
                          detect_agents_on_path and Install All Detected);
                          agent_notify.rs: desktop notifications by
                          notify-send, or on macOS GPUI's Notification
                          Center (show_system_notification; osascript only
                          outside an app bundle), a click on one showing
                          its terminal (on Linux where notify-send takes
                          --action), withdrawn when its attention clears
                          (on Linux where it takes --print-id;
                          agent_notify::clear), with
                          the sound `notification_sound` names
                          (notification_sound.rs: the compiled-in WAVs by
                          NSSound from memory on macOS, by paplay, pw-play
                          or canberra-gtk-play from a copy in
                          ~/.cache/impulse on Linux, the desktop's own
                          sound suppressed; a bell that beeped notifies
                          silently; choosing one in Settings plays it);
                          badge.rs: terminals needing attention plus pending
                          agent requests and Finish-ready tasks on the Dock
                          tile, or Unity's LauncherEntry by gdbus;
                          agent_send.rs: text for agents as a paste, queued
                          while one is mid-turn (AgentTracker::pending_text),
                          Send Selection to Agent, the agent items of
                          Problems' Fix with Agent, Review's comments menu,
                          conflicts' Ask Agent and a block's Send to Agent;
                          agent_composer.rs: the composer over an agent's
                          TUI with per-pane drafts, cursor-aware @ mentions
                          and clipboard image/file paste; agent_toolbelt.rs: the
                          toolbelt under its terminal, Review Turn, the
                          Turns menu with Restore and the Subagents menu;
                          agent_tasks.rs: `impulse
                          tasks` (show, wait, and new, finish and archive as
                          the user's own flows, task_requests::decide
                          saying whether New Task asks) and `impulse
                          project`; agent_messages.rs: messages between
                          agents, `tasks send|reply` and the inbox, over
                          impulse_kit::agents::task_messages),
                          editor tabs (GPUI Kit's Editor, themed, 24pt
                          breadcrumb & symbol path bar controlled by
                          editor_breadcrumbs and merged cleanly into the
                          pane header row in splits with clickable path and
                          LSP symbol dropdowns plus Diff/Preview/Copy
                          actions, cached lazily via EditorTab::refresh_symbols
                          and breadcrumb_key; file tree,
                          save through save_pipeline.rs: a "changed on
                          disk" question, the formatter and commands on
                          save in trusted folders with
                          impulse_kit::save_command; editor_watch.rs:
                          the open files' folders watched with notify, a
                          clean editor reloading what an agent or git
                          wrote, and the folders of images shown, read again
                          by image_files.rs; editor_git.rs: change marks against the
                          index painted over the gutter, the peek with
                          Revert, Stage, Diff and Review, Show Commit
                          for This Line (blamed when asked),
                          merge conflicts tinted with Accept Current,
                          Incoming or Both on each marker line
                          (EditorTab::conflict_bars), from
                          impulse_kit::git::editor_marks; Monaco's keys
                          (editor_actions.rs: block comment, Go to
                          Bracket, F8, Expand/Shrink Selection, Cursor
                          Undo, trim trailing whitespace…, Home and ⇧Home
                          to each cursor's first non-blank (gpui-base's
                          smart_home), ⌘L Expand Line Selection, the
                          Mac's ⌃ text keys, keyboard folding (⌥⌘[ ⌥⌘]
                          ⌘K ⌘0 ⌘K ⌘J), and linked HTML
                          tag names over impulse_kit::linked_tags), font
                          settings listing families (fonts.rs), bracket pair colors (impulse_kit::bracket_pairs),
                          with its guides and the matching-bracket box
                          (editor_brackets.rs),
                          tree-sitter grammars for Monaco's languages, with
                          the vs-dark/vs rules the themes inherit for
                          JSON and HTML, Monaco's TypeScript keywords and
                          capitalized types, and its shell builtins in the
                          type color, in .sh files and sh/shell Markdown
                          fences (monaco-bash, monaco-markdown;
                          base_rules.rs), links underlined
                          and opened on Cmd/Ctrl+click (editor_links.rs),
                          sticky scroll (impulse_kit::sticky_scroll),
                          the minimap over the editor's right edge, beside the
                          scrollbar (editor_minimap.rs on impulse_kit::minimap,
                          room kept by Editor::scrollbar_gutter), find and
                          replace (editor_find.rs: the terminal's FindBar at the
                          top with Monaco's replace row, ⌥⌘F, F3 / ⇧F3, over
                          GPUI Kit's search with SearchOptions; its own panel
                          off with searchable(false)),
                          word-based suggestions without a language
                          server (impulse_kit::word_completions, other
                          open files' words too per the setting);
                          occurrence and selection
                          highlights as range decorations from document
                          highlights or impulse_kit::occurrences, Monaco's
                          context menu, Go to Type Definition,
                          Implementations and Declaration through
                          DocumentLink::navigate, Peek Definition and
                          the places Go to References and the Go to
                          commands find in a peek docked under the
                          editor (editor_peek.rs), Change All Occurrences,
                          the Diff View (editor_diff.rs: the index
                          version read-only beside the buffer, aligned by
                          hatched padding view zones (gpui-base's ViewZone)
                          with one scroll offset, or inline in one read-only document,
                          under a bar with the summary, ↑ ↓, the layout
                          switch and Done; impulse_kit::git::diff_view;
                          lines and changed words tinted under the text in
                          Monaco's colors (gpui-base's set_line_backgrounds
                          and range fills), impulse_git::buffer_diff::changed_words,
                          lines with nothing to line up with tinted whole;
                          Monaco's diff gutter (set_line_decorations_width,
                          − and + against the code) and overview ruler;
                          long unchanged runs on both sides hidden
                          (gpui-base's set_hidden_ranges) behind a "hidden
                          lines" view zone; the git peek and conflict actions
                          sit in view zones too),
                          signature help over the caret with
                          impulse_lsp::signature; inlay hints
                          (editor_inlay.rs: DocumentLink::inlay_hints for
                          the lines on screen and 30 around, again after
                          edits and scrolls, drawn by gpui-base's
                          set_inlay_hints; editor_inlay_hints' Ctrl+Alt
                          modes); completion snippets with tab stops
                          (gpui-base's insert_snippet, the tab's
                          set_snippet_variables); smooth_scrolling
                          (gpui-base's set_smooth_scrolling, Go to Line
                          through animate_scroll_offset); Vim mode in
                          editor_vim.rs over impulse_kit::vim, its keys
                          taken ahead of GPUI Kit's in the VimNormal
                          context, the mode in the status bar), workspace trust, language
                          servers (lsp_hub.rs: one per server and folder for
                          the whole app, its events passed to each workspace
                          using it; missing servers told once and
                          looked for again after 15 s, crashed ones restarted
                          after 2, 10, 30 or 120 s, showMessage as toasts,
                          $/progress in the status bar, shut down at quit,
                          restarted when lsp.json changes their command,
                          args or options (LspHub::reconfigure, watched by
                          Workbench::start_lsp_config_watch);
                          impulse-lsp's requests time out with
                          $/cancelRequest, documents sync by changed
                          ranges where the server takes them, and
                          completions reach GPUI Kit's editor as one
                          character-column edit each (a snippet's
                          additionalTextEdits kept apart),
                          impulse_lsp::completion::editor_completions) (code actions, formatting, rename in
                          Monaco's inline box (EditorTab's RenameBox) and
                          references with edits across files), the
                          headless snapshot mode of debug builds
                          (debug_snapshot.rs: the --impulse-snapshot
                          flags, actions and dump= format, edit= and
                          lsp= driving the editor (EditorTab::debug_edit
                          and debug_lsp); window images by ImageMagick's
                          import on X11, and on macOS rendered off screen
                          by GPUI's Window::render_to_image, which needs
                          impulse-app's `snapshot` feature (GPUI's
                          test-support, refused in release builds); there
                          windows open unshown and stay transparent and
                          click-through (crate::open_window, keep_hidden)
                          in an accessory app (no Dock icon, menu bar or
                          notifications), and the run draws their frames
                          itself, keep_drawing, as GPUI draws none for a
                          covered window; GPUI's pointer stays off them
                          except where an action clicks, keep_pointer, so
                          the user's real mouse never hovers in a shot)
                          that scripts/smoke and scripts/docs
                          drive, the
                          Component Gallery of debug builds
                          (component_gallery.rs: every built-in theme's
                          chrome in a window of its own),
                          --install-lsp-servers;
                          scripts/spike/linux-shot.sh screenshots it on Linux
vendor/                   fonts, lucide, highlight.js (the website's)
                          (committed; refreshed by scripts/vendor-*.sh);
                          gpui-kit/ (GPUI Kit's gpui-base and
                          gpui-component, patched in place through
                          [patch.crates-io]; its README lists the patches)
assets/                   file icons + icon-mapping.json (read at run time,
                          copied into the packages), logo, DMG background;
                          icons/impulse/, icons Impulse draws
                          in Lucide's style where Lucide has none
                          (flag-checkered, progress-arc, spinner-spokes,
                          symbol-variable), compiled into the app
                          (resources.rs OWN_ICONS) and loaded as icons/<name>.svg;
                          sounds/{ack,two-tone,chime}.wav, the notification sounds
                          (made by scripts/sounds/make-notification-sound.py,
                          compiled in by notification_sound.rs);
                          macos/: Info.plist.in (the Mac bundle's
                          Info.plist, filled in by package-macos.sh) and
                          Impulse.entitlements
docs/                     user documentation, one Markdown page per area;
                          docs/images/ is generated by scripts/docs/capture.py;
                          docs/plans/ holds plans (not published)
website/                  impulse-terminal.app: homepage with real-app micro-reels
                          (website/assets/reels/), docs page template
                          (built by scripts/build-site.py)
scripts/                  build.sh, release.sh, package-linux.sh and
                          package-macos.sh (the packages), vendor-*.sh,
                          build-site.py, docs/ (screenshot and reel capture),
                          smoke/ (release smoke checks), frames.sh (frame times),
                          check-macos.sh
                          (type-check the app for macOS from Linux),
                          sounds/ (the notification sounds), spike/
CHANGELOG.md              user-facing changes per release
```

Dependency direction: `impulse-app` → {`impulse-kit`, `impulse-git`, `impulse-lsp`, `impulse-protocol`, `impulse-terminal`}; `impulse-lsp` → `impulse-kit` (`impulse-git` and `impulse-terminal` depend on no other workspace crate); `impulse-cli` → `impulse-protocol`. `impulse-app` pins `gpui-kit` exactly and gets GPUI through it, with GPUI Kit's `gpui-base` and `gpui-component` from `vendor/gpui-kit/` (`[patch.crates-io]`). Command blocks are listed without their output; fetch one block by id when you need it.

### Why the crates

- **impulse-kit** has no UI and no platform frameworks, so its logic is headless-testable on any OS. No GPUI there.
- **impulse-git** uses libgit2 (`git2`, vendored 1.9.7, built WITHOUT network transports) for reads (status, diff/hunks with word-level spans, blame, log, ignore checks). Writes (stage, commit, push/pull, stash, branches, worktrees, conflict resolution) run the `git` CLI, and destructive ones take a safety snapshot under `refs/impulse/` first so they can be undone. Aborting a merge, cherry-pick or revert falls back to a hard reset plus the work recorded when the operation started (`<git dir>/impulse-operation.json`) when git's own `--abort` refuses. No OpenSSL anywhere. New git APIs use the real `git` CLI as the test oracle.
- **impulse-lsp** owns language-server processes with hand-rolled Content-Length framing, no UI and any executor.
- **impulse-terminal** wraps alacritty_terminal, a complete, battle-tested VT emulator: the PTY, grid/scrollback, damage tracking, selection, scrollback search, and OSC 133/7/6973 command-block tracking. `impulse-app` owns all rendering and input encoding.
- **impulse-protocol** is shared by the app and the CLI, so the control socket's messages have one definition.

### Golden-fixture parity (important)

Behavior is checked against fixtures generated from the original Rust implementation (tag `v0.29.0`), the spec the Swift app was also held to: `impulse-kit/tests/fixtures/` and `impulse-git/tests/fixtures/` (themes → Monaco JSON, git hunks/word-diff/blame/status, shell-parser tokenizations, file-tree patches, palette filtering, glob, close risk). Treat fixtures as the spec: never regenerate them from the code's output. If behavior changes intentionally, update the affected fixture explicitly in the same commit and say why.

## Build & Development Commands

```bash
./scripts/build.sh --dev             # debug build: target/debug/impulse-app (+ the CLI); on the Mac with the snapshot feature
./scripts/build.sh                   # release packages in dist/ (package-linux.sh or package-macos.sh)
./scripts/build.sh --sign --notarize --dmg   # macOS: signed, notarized dist/Impulse.app + .dmg

cargo run -p impulse-app -- --cwd <folder> --open <file>   # the app
cargo build --profile dev-app -p impulse-app -p impulse-cli   # optimized, still the dev data folder (target/dev-app/): the app to try out
cargo build -p impulse-app -p impulse-cli --features impulse-app/snapshot   # Mac: the build capture.py/run.py snapshot (window images)

cargo test --workspace
cargo test -p impulse-terminal       # block/OSC/history tests
cargo test -p impulse-kit            # logic vs the golden fixtures
cargo test -p impulse-git            # git layer vs the golden fixtures and real git
cargo test -p impulse-lsp            # LSP client (+ rust-analyzer e2e)
cargo test -p impulse-protocol -p impulse-cli   # control protocol, MCP, CLI
scripts/check-macos.sh               # cargo check for macOS from Linux
cargo fmt && cargo clippy
```

A debug build (debug assertions on) keeps its own settings, session, socket and data under `impulse-dev`, so it runs beside an installed release.

`.github/workflows/tests.yml` runs `cargo fmt --all --check` and `cargo test --workspace --locked` on Linux and macOS for pushes to main and for pull requests: keep the workspace formatted with `cargo fmt`, not `rustfmt` by hand (it takes each crate's edition from Cargo.toml).

## Key patterns

- **Window, workspaces, tabs, panes:** each window is one `Workbench` entity, opened by `open_main_window` (every window goes through `crate::open_window`, so snapshots can keep it off screen). It holds `Vec<Workspace>` (`workspace::Kind::Folder` or `Scratch`), each with its own `Vec<Tab>`; a `Tab` is a `LayoutTree<PaneId>` plus `panes: HashMap<PaneId, Surface>`, with `focused`, `zoomed`, `preview` and `pinned`. `Surface` is the closed list of what a pane shows; a new kind of pane is a new variant. Drawing is in `workbench_chrome.rs` (sizes from `impulse_kit::chrome::metrics`, colors from `ChromePalette`) and `workbench_panes.rs`. Any notify on something on screen renders the workbench, so the chrome's parts (`workbench_chrome/parts.rs`: titlebar, Workspaces section, panel header, panel, status bar) are `ChromePart` views drawn `.cached()`: `cx.notify()` on the workbench redraws them all, and anything they show that lives elsewhere has to reach it (`Workbench::follow` with a key of what the chrome shows of a pane's view, an observer, or `Workbench::sync_chrome` for what is only known while drawing). Only the status bar follows the cursor. A working ring in a part (`agent_views::working_ring`) only notes its place there (`parts::ring_place`); `RingLayer` paints them over the chrome, so turning them (`Workbench::turn_rings`, from `start_spinner` while an agent works and the window is in front) draws nothing else again. Panes are kept the same way (`parts::kept`, all but images and terminals, which keep their grid: `TerminalGrid`), so a surface's view has to notify for everything it shows, and once more when laying it out changes what it drew (`ReviewView::settle_scroll`). Views are GPUI entities that `cx.notify()` themselves and report up through events the workbench subscribes to (`TerminalViewEvent`, `EditorTabChanged`, `ReviewEvent`, `RepositoryEvent`); app-wide state is a GPUI `Global` (`SettingsStore`, `RepositoryStore`, `CommandHistory`, `Toasts`, `IncreaseContrast`). Git, disk and process work runs in `cx.background_spawn`, and its result comes back through `update` on the main thread. Closing goes through `close_flow.rs` (pinned tabs, unsaved editors, then running work from `impulse_kit::close_risk`); what closed is kept as a `SessionTab`/`SessionWorkspace` for `Workbench::reopen` and the Undo toast. Every dialog opens through `overlays::open_dialog` (alerts through `alert::Alert::show`), never GPUI Kit's directly, so debug builds can report where it is. While one is open it keeps the keyboard: `Workbench::focus_active` goes through `WindowExt::focus_under_dialogs` (a vendored patch), so a file shown under it gets the focus only when it closes.
- **Commands, keys, settings:** there is one action, `commands::RunCommand { id }`; the palette, the menus (`menus.rs` over `impulse_kit::menus`) and shortcuts all send it, and `Workbench::run_command` matches on the id. `commands::catalog` lists them (`impulse_kit::command_palette::builtin_items` plus the `WORKBENCH`/`PANES`/`BLOCKS` tables). Shortcuts come from `impulse_kit::keybindings::bindings(overrides, Platform::current())`: `commands::bind_keys` binds them tagged `COMMAND_KEYS`, and `commands::rebind_on_change` swaps them in place when `keybinding_overrides` or `custom_keybindings` change. Key contexts are `Terminal`, `CommandEditor` and `ImpulseEditor`; on Linux plain Ctrl+letter chords go to the shell in a terminal (`keybindings::is_shell_chord`), reaching their commands with Shift added (`keybindings::terminal_aliases`); the editor keeps its editing keys (`editor_keeps`) and Vim outranks both (`editor_vim::command_overrides`). Every setting is one line in `impulse_kit::settings`'s `settings!` list (field, settings.json key, default) plus a `settings::catalog()` `SettingItem`, which feeds the Settings tab and `settings::json_schema()` (checked in the editor by `settings_json.rs`). `SettingsStore` (`get`, `update`) watches `settings.json` and merges edits made outside Impulse with its own (`Settings::merged`). Impulse's files live in `impulse_kit::paths::data_dir` (`~/Library/Application Support/impulse` on macOS, `$XDG_DATA_HOME/impulse` on Linux; debug builds use `impulse-dev`), and `IMPULSE_NO_PERSISTENCE` turns saving off.
- **Session restore:** `session.rs` over `impulse_kit::session` (`SessionState` → `SessionWindow` → `SessionWorkspace` → `SessionTab` → `SessionSurface`) writes `session-state.json` at quit and, so a crash loses little, from `session::init`'s 15-second autosave whenever `SessionState::autosave_key` changes (structure only, not titles or frames). `SessionState::persist` writes the scrollback files, named by content (`scrollback_file_name`), and removes stale ones only after the JSON is written. Window frames are stored in AppKit's coordinates (`frame_string`, `session::saved_bounds`) so the file means the same on both platforms. Nothing is restored when `restore_session` is off or the launch named a folder, command or file (`--cwd`, `--run`, `--open`).
- **Terminal:** `impulse_terminal::TerminalBackend` owns the PTY, grid, scrollback, damage, selection, search and OSC 133/7/6973 block tracking; `TerminalView` owns painting and input. Output is event-driven: `set_wakeup_callback` pings a channel, and `TerminalView::drain` on the main thread runs `poll_events` → `take_damage` → `cx.notify()`, at once after a quiet spell and then paced by `DrainPace` (every 4 ms on screen, 40 ms for a terminal no frame draws, which a prompt, a command's end, a password prompt or the exit cuts short: `is_urgent` in `backend.rs`). The grid is a cached view of its own, `TerminalGrid`, inside `TerminalView`, which can't be cached itself (GPUI reuses nothing inside a cached view it redraws): every `cx.notify()` of the terminal draws the grid too, and what shows only in the input bar or the toolbelt (the spinner, the elapsed time, typing) calls `TerminalView::notify_controls` instead. Painting is one `canvas` building a `Frame` from `TerminalView::snapshot`: `write_grid_to_buffer` fills a binary grid (`FIXED_HEADER_SIZE` header, `CELL_STRIDE` cells) parsed by `Grid::read`, re-read only after damage or a scroll/resize; the block overlay is cached by `block_overlay_key`. `Frame::paint` paints in layers (`window.paint_layer`: backgrounds, images under the text, matches and selection, text, underlines, images over it, cursor, chips, sticky header, hints), as GPUI otherwise looks up what every glyph overlaps; inside one it draws quads, paths, glyphs and images in that order, so what covers text needs a later layer. Rows are shaped once and each glyph placed at its own cell (`Frame::paint_text`); box-drawing characters are shapes (`terminal_glyphs::paint`), and `RowLayout` collapses blank padding between blocks. A trackpad scrolls by the pixel (`TerminalView::scroll_smoothly`): the display offset is whole rows, `part_row` how much of the row below shows, which the backend then counts as part of the viewport (`set_extra_row`); whole rows for a mouse wheel, the alternate screen and programs that read the mouse. The input bar stands in for the prompt, which isn't drawn: with a screenful of output the view is scrolled up by the prompt's height (`Tuck`, no further than `BlockOverlay::rows_above`), so a display offset above 0 can still be the newest output (`Tuck::at_newest`, which `TerminalView::fit` follows through a resize). The scanner also picks out kitty graphics APCs and the CSI sequences that clear images (erase display, the alternate screen, `ESC c`) and answers `CSI 16 t` and primary device attributes (`DEVICE_ATTRIBUTES` in `backend.rs`, kept from alacritty, whose VT102 answer stalls `kitten icat`); `graphics::ImageStore` keeps the images, read by `TerminalBackend::image_layer` and `image`, placeholder cells arrive as `EXTRA_IMAGE_CELL` extras, and `TerminalView::fit` tells the PTY the cell's size in device pixels, which programs size images by. Find (`search.rs`) looks near the viewport at once and leaves the rest to a `SearchJob`, which takes the terminal's lock for 500 rows at a time and keeps matches by absolute row (`Rows`: the block tracker's base, with `GridChanges::epoch` for when rows move: a resize, a clear, the other screen), so output between slices doesn't shift them; next and previous step through what it counted until the grid changes. The reader thread starts the shell too (one at a time across terminals, `SPAWNING`), so neither a new tab nor a restored session waits for it: until then, and once the shell is gone, `TerminalBackend::child_pid` and `TerminalView::shell_pid` are `None`, input and resizes wait in the queue, a terminal closed meanwhile starts none, and one that can't start says why in its grid and keeps its pane (`TerminalEvent::StartFailed`). A shell's end is always reported with its exit status (`TerminalEvent::ChildExited`), also when the PTY's end is read first (`exit_code_after_end`), as that closes its pane. Password prompts are found by the PTY's termios (`InputModeWatch`), looked at after each read and a few times after that (`INPUT_MODE_LOOKS`), as echo may go off with nothing printed. Answers to programs' queries (cursor position, device attributes, colors, cell size, graphics) go out from the reader thread itself (`Replies` in `backend.rs`), never by way of the main thread. The reader thread scans each read before it takes the term's lock (`OutputPipeline::scan`, which also looks up OSC 7's folder), then parses it under the lock (`apply`), and of resizes queued in a row does only the last (`next_command`). The core drops any OSC over its limit (`osc_scanner`'s `MAX_OSC_LEN`) before vte sees it, and keeps alacritty's scrollback at the user's limit plus `SCROLLBACK_HEADROOM`, trimming it itself so block rows stay exact. Keys go through `impulse_kit::key_encoder::encode`, or `impulse_kit::kitty_keyboard` once a program pushes kitty flags (`TerminalMode::KITTY_*`, bits 11–15). Alt is Meta per `terminal_option_as_meta` on macOS (`key_encoder::alt_is_meta_held`) and always Meta on Linux. Text Impulse types into a terminal is quoted for that terminal's shell (`impulse_kit::shell::quoting::quoted`/`escaped` with `TerminalView::shell`; fish quotes differently) and has its control characters stripped (`quoting::without_control_characters`). Completions escape only the completed part (`CompletionCandidate::kept_prefix`). A cursor blinks through `command_editor::Blink` (the grid's and every `CommandEditor`'s), whose timer runs only for the focused caret of the active window while frames draw it: `Blink::drawn`, called in `render`, starts and stops it. The input bar is a `CommandEditor` (`command_editor.rs`) fed by `impulse_kit::completion` and `command_history::CommandHistory` (`history.sqlite3`). A dropped `TerminalView` hangs up its shell with `TerminalBackend::close` without waiting for it; while the shell exits its output is still read (`stop_child`: on macOS a shell that writes as it exits, as fish does, can't finish exiting otherwise); at quit `impulse_terminal::wait_for_closed_terminals` waits for them all at once, so quitting costs the slowest shell, not their sum. Programs the user detached run on, but one left suspended in the shell's session is hung up and continued (`left_behind::continue_stopped`), as nothing else could reach it.
- **Shell integration:** `impulse-kit/resources/shell-integration/{bash,zsh,fish}.sh` (compiled in, `impulse_kit::shell::integration::script`) are loaded by `shell_launch.rs` (bash `--rcfile`, zsh a `ZDOTDIR`, fish `--init-command`). They emit OSC 133 marks, OSC 7 (cwd) and OSC 6973 (`Command=`, percent-encoded, and not sent at all past 60,000 bytes, as the scanner drops anything over 64 KB and part of a command mustn't be offered to run again; `Names=` and `Path=` only on change, in bash names only after a command that may define some). Their OSC 7 names `localhost`, so no prompt runs `hostname`. Every mark carries the terminal's nonce (`IMPULSE_SHELL_NONCE`, `OscScanner::with_nonce`); once one has arrived, marks without it are ignored, so printed output can't fake them. Commands reach the shell as typed text; before one with brackets or quotes fish gets a key first (`integration::before_typing`), at which `fish.sh` puts plugins' bindings of those characters aside until the command runs (fish-autopair would close them). Not a paste: fish expands no abbreviations in one and drops the leading space that keeps a command out of history.
- **Editor:** GPUI Kit's `Editor`/`EditorState`. Its `gpui-base` and `gpui-component` crates are vendored in `vendor/gpui-kit/` and swapped in with `[patch.crates-io]`; gaps that can only be fixed inside GPUI Kit are patched there, each marked `// Impulse:` and listed in `vendor/gpui-kit/README.md`. One `EditorTab` per file, loaded and saved by `impulse_kit::text_file` (UTF-8 only, BOM kept, writes through symlinks; over `LARGE_FILE_SIZE` read-only, over `MAX_EDITOR_FILE_SIZE` not opened, and `Workbench::offer_pager` pages it in a terminal instead). Saving is `save_pipeline.rs`: it asks if the file changed on disk, and runs formatters and commands on save only in trusted folders. `editor_watch.rs` reloads clean editors with `EditorTab::reload_from_disk`, one undoable edit. The index version the change marks compare with is read again only when the file's index entry is another one (`impulse_git::base_content_if_changed`). Monaco, as the Swift app shipped it, is the reference: its keys (`editor_keys.rs`, bound in `ImpulseEditor > Input`), its token colors (`kit_theme.rs`, `base_rules.rs`), Vim mode (`editor_vim.rs` over `impulse_kit::vim`, in the `VimNormal` context). Language features plug into GPUI Kit's providers: `lsp_hub::DocumentLink` implements `CompletionProvider`, `HoverProvider`, `DefinitionProvider` and `CodeActionProvider`, and editors with no server get `WordCompletions`.
- **Language servers:** a workspace's `LspHub` exists only once its folder is trusted (`Workbench::enable_lsp`). The servers themselves are app-wide (a thread-local registry keyed by server id and project root), shared by every workspace and window that needs them, and stopped once none does. `LspHub::servers_for` starts only servers that `lsp.json` names and that are installed, in the file's project root (`impulse_lsp::config::detect_project_root`), never above the trusted folder (`WorkspaceTrust::trusting_folder`). The global `lsp.json` (`$XDG_CONFIG_HOME/impulse/lsp.json`, else `~/.config/impulse/lsp.json`) may define servers; a project's `.impulse/lsp.json` may only choose among existing ones. `LspClient::request` is a future with a per-method timeout (`timeout_for`); a timed-out request fails and the server gets `$/cancelRequest`. Each open document has one `DocumentLink` per server, shared by every editor of the file in any window, and `DocumentLink::sync` runs before each request so it's never answered against old text. Edits reaching other files (rename, code actions, `workspace/applyEdit`) are applied by `workspace_edits.rs` (`PendingEdit` over `impulse_lsp::workspace_edit::WorkspaceEdit`): open editors take their part as one undo step, other files are rewritten on disk, and creating, moving or deleting files, or editing outside `user_edit_boundary`, asks first. Crashed servers come back after `RESTART_DELAYS`; `LspHub::reconfigure` restarts those whose `lsp.json` entry changed.
- **Review and History:** native GPUI. `ReviewView` is one GPUI `list` (`ListState`) of `Row`s. `rebuild_rows` splices only the changed range, so the list stays where it was scrolled. Diffs are read in the background with `impulse_git::scoped_diff::diffs_in_scope` (one diff of the scope, each file's the same as `file_diff` gives; `tests/scope_diffs.rs` compares them; a file replaced by a symlink, two deltas to git, is one `TypeChanged` file with both sides, acted on only as a whole: `FileDiff::whole_file_only`), a new scope's shown as they're read, the file list first (`show_part`), and syntax colors come from GPUI Kit's tree-sitter `SyntaxHighlighter`, old and new sides separately (`review_view/syntax.rs`), in the background when a file is first drawn (`ensure_syntax`; plain until they're there), and an unchanged file's diff (the same `Arc`) keeps its own through a refresh. Live scopes are re-read only when the repository's watcher has fired and the view is drawn again (`refresh_if_stale`); a fixed commit never is. Reads are numbered (`review_view/reads.rs`): one quiet read at a time, only the latest one's result is shown, and one that's superseded stops between files. Comments are `impulse_kit::review_comments::CommentStore` files in the data directory (`review/<digest>.json`), never in the repository. `HistoryView` reads 300 commits first and `LATER_PAGE` at a time after that, the graph's rows and search keys worked out with them in the background (`Page`), and shows the selected commit's diff in an embedded `ReviewView`: with the keyboard once the selection rests on it (`REST`), the diff before staying until it's there (`ReviewView::show_scope`). A change in the repository marks Review, History and an editor's git marks stale, and they read again when they're next drawn, so hidden tabs cost nothing.
- **Markdown preview:** `markdown_view.rs`'s `MarkdownPreview` draws `impulse_kit::markdown_blocks`, parsed by comrak with raw HTML left out; don't turn it back on (`markdown_preview` sets `render.r#unsafe = false`). Agents' text goes through `markdown_blocks::parse_message` instead, which leaves nothing out: HTML is literal text and hidden characters are written out (`hidden_text::revealed_prose`). `impulse_kit::markdown_page::Page` flattens the blocks into `Row`s (a list item, a table row, 8 lines of a code block), each with the quotes and items it sits in, and a GPUI `list` draws only those on screen; nothing in `render` may cost more in a longer document. The view belongs to its `EditorTab` (`set_preview`) but is drawn by `Workbench::editor_pane` as a cached view beside the editor's, never inside it: GPUI redraws every view inside one that changed, so each blink of the caret would redraw the page. It reads the editor's text only when it changes (parsed in the background once typing pauses, `PARSE_DELAY`, and every `PARSE_EVERY` while it doesn't), splices the rows that differ (`Page::rows_changed`) and keeps its place. Code is highlighted in the background and its colors are kept with the document, by block. Fenced `mermaid` blocks flatten into a single `Content::Mermaid` row (keeping their source in `Page::texts` so selecting and copying across the page still copies the Mermaid source; `parse_message` leaves them as plain code blocks in agent prose) and render offline to theme-aware SVG in `impulse_kit::mermaid` off the main thread (`render_mermaid` into `MermaidCache`, keyed by `(source, MermaidTheme)` and refreshed live via `MermaidColors` when the theme changes), with a **Source**/**Diagram** toggle and graceful fallback to the fenced source block when unsupported, malformed, or past size/complexity limits. A row must have its height before it's scrolled to, or the text below it jumps: images' sizes are read from their headers in the background (`measure_images`), and their rows measured again once they've loaded. GPUI keeps a picture by its path for good, so whatever shows one from a file tells `image_files::show` the file's version, which drops one read from another (the preview, image tabs and the ⌘ preview of a path in a terminal). The selection is two places in the document (`markdown_page::At`), not painted elements, so it covers rows that aren't drawn; the preview handles its own mouse events and is one participant in the window's `TextSelection`. What was painted where is in `markdown_text.rs`'s `Screen`, rebuilt each frame and emptied when the document changes. The `editor-preview` smoke scenario drives all of this with `preview-do=`.
- **Git only:** Impulse talks to git (libgit2 through `git2` for reads, the `git` CLI through `impulse_git::cli` for writes) and nothing else: no hosting platform's CLI or API (`gh`, `glab`, REST), so every feature works the same on any host. Host-facing bits stay generic: `impulse_kit::git::refs::RemoteWebUrl` only rewrites a remote into `https://host/owner/repo`, and after a push the server's own `remote:` lines are shown (`GitServerMessage::parse`), links included. Anything new must work from git alone. Each repository root has one `RepositoryState` (`RepositoryStore::state`), refreshed by `impulse_git::RepoWatcher` (not back to back while changes keep coming: `Pace`) and after every action, at once. A refresh is one walk of the working tree on a repository kept open (`impulse_git::RepoReader`), giving what `snapshot` and `all_statuses` give apart (`tests/reader.rs` compares them); an index libgit2 can't read, sparse or split, is read from a plain copy git writes outside the repository when it changed (`plain_index`), and what a sparse checkout leaves out is kept from counting as deleted (`left_out`); writes go through `RepositoryState::run`, one at a time per repository, destructive ones after a safety snapshot under `refs/impulse/` (`impulse_git::safety`; with `require_snapshot`, not at all if it fails). Aborting a merge, cherry-pick or revert is `impulse_git::operation_abort::abort`, which falls back to the work recorded at the start (`<git dir>/impulse-operation.json`) when git's own `--abort` refuses. New git APIs use the real `git` as the test oracle.
- **Workspace trust:** `impulse_kit::trust::WorkspaceTrust` (one `Arc` shared by every window, `Workbench::trust`, saved in `trusted-folders.json`) lists the folders whose code Impulse may run on its own, plus folders kept restricted inside a trusted one (`restrict`: tasks made from someone else's branch, `TaskRecord::from_remote`). Language servers, formatters and commands on save, background fetch (`start_auto_fetch`) and project-config commands check it; anything new that runs project code unprompted must too. libgit2 reads never run repository-configured programs. Git CLI reads in untrusted folders go through `RepositoryState::read_git` with `cli::restricted_environment` (no fsmonitor, hooks, filters or merge drivers, and no lazy fetch or transport: `GIT_NO_LAZY_FETCH`, `protocol.allow=never` with `ext`, `file` and every `protocol.<name>.allow` the repository sets overridden to `never`), and git commands Impulse runs on its own take `trusted` and use it through `operations::reading_environment` (`is_merged`, `predict_conflicts`, `merge_base`, `changed_paths`, `branch_details`, `safety::create_with`, `working_tree_commit` and `prune`, `ignored::nested_repositories`, and History's reads in `impulse_git::log`). Every git command starts with `cli::ALWAYS_ARGUMENTS` (`-c log.showSignature=false`): showing signatures would run a repository's own `gpg.program` and mix its output into what Impulse parses. Restricting a folder restricts its tasks too (`workbench_trust::revoke_with_tasks`) and stops its language servers, ones still starting included (`LspHub::stop_untrusted`); a task made from a commit no local branch or its upstream holds (`impulse_git::branches::is_own_commit_except`, leaving out the branches New Task from Branch made to track someone else's) starts restricted, as one from a remote branch does. Files a repository could plant are read without following symlinks and with a size limit: `impulse_kit::safe_fs`, `project::read_file`, and in impulse-git (which can't use impulse-kit) `raw::read_git_file` and `write_git_file`. `Workbench::request_trust` runs whenever a workspace is shown: servers start if it's trusted, otherwise `present_trust_prompt` asks once (`Workspace::declined`). The `workspace_trust` setting off, or `--trust`, skips asking.
- **Tasks:** a branch checked out at `<repo>.worktrees/<branch>` (`impulse_kit::git::worktree_tasks`), opened as a workspace; `.git/impulse/tasks.json` (`task_registry::TaskRecord`) lists the ones Impulse made, and `TaskRegistry::reconcile` adopts Claude Code's own worktrees (`<repo>/.claude/worktrees/<name>`, `claude --worktree` and subagents with worktree isolation) as tasks started for it. What each task changes (`tasks::changes`) is read from the snapshots open workspaces hold (`repository_state::held_snapshot`) and, for the others, a few working trees at a time (`tasks::snapshots`). Overlaps come from `impulse_kit::git::task_overlap`, with `operations::predict_conflicts` (`git merge-tree`) on demand; `operations::is_merged` counts squash merges. Archiving (`task_cleanup.rs`) refuses a task holding a nested repository and revokes the task folder's trust. Finish Task (`task_finish.rs`) lands with `impulse_git::landing::merge_and_push`: a `--no-ff` merge in a throwaway worktree, pushed as the base, never touching the main checkout (`merge_locally` without a remote). `landing::delete_landed_branch` deletes the branch only if it hasn't moved. New Task can carry the main checkout's uncommitted files along (`impulse_git::change_move::move_changes`, with `change_move::undo`). Every way a task is archived notes what became of it in `.git/impulse/ended-tasks.json` (`ArchivedTask::note_ended`, `impulse_kit::git::ended_tasks`; a restore takes it out), which `tasks show` and the other task requests answer from for a name no task has any more (`tasks::ended_task`), and then calls `Workbench::tell_task_ended`. Task terminals and scripts get `IMPULSE_TASK`, `IMPULSE_TASK_SLOT` and `IMPULSE_REPO_ROOT` (`tasks::identity`).
- **Project config:** `impulse_kit::project::config::ProjectConfig::load` reads the main checkout's `.impulse/project.toml`, committed or not (`tasks::load_project_config` goes through `main_checkout_root`, so every task gets what was saved). The local, never-committed `.git/impulse/project.toml` is layered on top and wins key by key (actions by name). A file's commands run only after the user trusts that exact content (`ProjectTrust`, by digest, in `project-trust.json`), and editing it asks again. Per-task values (`[worktrees.ports]` offset by the slot, `[worktrees.env]` placeholders) come from `project::task_environment`. Project Setup (`project_setup.rs`) proposes settings from `project::detector::suggest` and `project::compose_file::ComposeFile` and saves only its managed sections (`project::settings_file`); a local file Impulse wrote (`settings_file::is_written_by_impulse`) is folded in and removed, one edited by hand is left alone. On `RepositoryEvent::HeadMoved`, `dependency_prompts.rs` offers the `[on_change]` commands for the changed files (`project::dependency_changes`, which reads the reflog) and, after a merge, the check script.
- **Agents and the control socket:** each `TerminalView`'s `AgentTracker` finds a CLI agent from the foreground process (`agent_process.rs`) and `impulse hook` events (`impulse_kit::agents::hook_events`), driving `AgentStateMachine` (the Agents menu, tab dots, notifications, badge). What needs the user is counted in one place, `impulse_kit::agents::counts::AgentCounts` (blocked agents, requests, Finish-ready tasks, messages held behind a draft; finished agents apart), for the Agents button, its menu, Agent Activity, the sidebar and the badge. Text with Return never goes into an agent that's `NeedsInput`, as it could accept the highlighted choice (`TerminalView::asks_something`): Agent Activity's composer keeps it, `paste_into_program` leaves Return out. Clear in Agent Activity only hides messages (`impulse_kit::agents::cleared_replies`, beside `replies.json`), as agents read replies later. The app has one control socket (`control_server.rs`: the data directory on macOS, `$XDG_RUNTIME_DIR` on Linux; 0600, peer uid checked); every terminal gets `IMPULSE_SOCKET`, `IMPULSE_PANE_TOKEN` and `IMPULSE_CLI` (`control_server::terminal_env`), and the pane's window answers (`Workbench::handle_control`). Requests that start processes or write files (split, tab, checkpoint, tasks new/finish/archive, workspaces open/close, close-terminal, creating a file for `impulse edit`, comments resolve), `blocks` and `editor` also require the caller to be the pane's shell or a descendant (`control_server::descends`, the peer pid from `SO_PEERCRED` on Linux or `LOCAL_PEERPID` on macOS); otherwise work runs in the pane's folder, not the caller's. Turns are checkpointed under `refs/impulse/checkpoints/`, pruned every `TURNS_PER_PRUNE` turns (never a terminal's latest one). `impulse mcp` is `impulse_protocol::mcp::McpServer`: each tool call is one control request, answered with text plus `ControlResponse` data typed in `impulse_protocol::agent_tools`, with no `outputSchema`; it answers `initialize` (`PROTOCOL_VERSIONS`) and the stateless 2026-07-28 revision (`server/discover`), offers no tools outside Impulse, and settings can turn tools off (`agent_hooks::disabled_mcp_tools`). The Agent Integration dialog (`agent_integration.rs`) installs through `impulse_kit::agents::{hook_installer, mcp_installer}`: `claude mcp add-json` (never editing `~/.claude.json`), a table in Codex's `config.toml`, for opencode the plugin folder from `impulse-kit/resources/agents/opencode-plugin/`, and for Pi one extension file, `impulse-kit/resources/agents/pi-extension/impulse.js` (`hook_installer::PI_EXTENSION`, in `pi_agent_directory`'s `extensions/`; Oh My Pi, `omp`, gets the same file in `omp_agent_directory`'s, see below), which reports Pi's events under Claude Code's names (`hook_events::hook`, `reply`; replies read as `hook_events::reads_plugin_replies`), registers Impulse's tools as Pi's own (`impulse_<tool>`, from the pane's `impulse mcp`) and answers Pi's `project_trust` from `WorkspaceTrust::verdict` (`agent_hook_project_trust`); a dialog before Pi's first turn reports `prompt.start` and `prompt.closed` (`AgentHook::Answered`: needs input, then idle), and inbox messages wait for the first prompt `pi -- <brief>` gave it (Pi drops it when a message starts a run first); a Pi started by the pane's Pi (`IMPULSE_PI_PID`) reports nothing. The same file runs in Oh My Pi (told apart by omp-only API methods, `isOhMyPi`) as `impulse hook omp`, by omp's events (`ohMyPi`: a run ends at an `agent_end` without `willContinue`, an aborted one is Esc, `tool_approval_requested` and its `ask` tool are prompt.start/prompt.end, notes go back as `additionalContext`, the summary through `before_agent_start`'s `systemPrompt` list; no folder trust); its task tool's subagents load the extension again in omp's process and, told by `ctx.agent.kind == "sub"`, report as Claude Code's subagents do (`SubagentStart`/`SubagentStop` with `agent_id`, followed by `follow_subagents`). Antigravity (`agy`) gets hooks named `impulse` in its global `~/.gemini/config/hooks.json` only (`hook_installer::AGY_HOOKS_FILE`, never a project's `.agents/hooks.json`) and an `mcpServers` entry in `~/.gemini/config/mcp_config.json` (`mcp_installer::AGY_MCP_FILE`) without `env`, as agy expands no `${…}` there and the launcher's `sh -c` inherits the pane's variables; `impulse hook agy` reads agy's camelCase input (`args::agy_arguments`) and, as agy reads answers strictly, always prints a JSON object, `{}` for nothing, also outside Impulse (`hook_reply::agy_empty`, `agy_inject_system`, `agy_ask`, `agy_deny`, `agy_continue`). Its events map through `hook_events::hook_with` with `Details` (`SessionStart` is `AgentHook::ConversationStarted` so a lazy conversation start doesn't split an already-`Working` turn; the turn starts at `PreInvocation` 0 or omitted; `Stop`'s `terminationReason` tells Esc and errors apart; `hook_reply::agy_ask` marks `NeedsInput` locally until `PostToolUse` or the next `PreInvocation`); `PostToolUse` must answer `{}`, so its notes wait in `AgentTracker::pending_hook_notes` for the next `PreInvocation` (`Reply::FlushPendingNotes`). A conversation `invoke_subagent` starts reports through the same hooks: `agent_hooks::agy_subagent` tells it from the agent's (`AgentTracker::agy_subagents`), maps its events to Claude Code's subagent ones, drops its `pending_hook_notes` on subagent `Stop`, and refreshes `AgentStateMachine::touch_hook` so long-running subagents don't trip `silence_with_hooks`; a Stop without `fullyIdle: true` (proto3 omits `false`) leaves them running in the background (`Subagents::turn_ended_in_background`, the agent `AwaitingSubagents`) until the agent's next turn takes their results (`Subagents::all_reported`). Worktree tasks start `agy` with `--add-dir <common-git-dir>` (`task_requests::command`) so `git` works inside its sandbox. Every `tasks` request works on the caller's repository or another one it names, by `--repo` (the tools' `repository`, any checkout of it) or a workspace's absolute path in place of a name (`agent_messages::resolve_anywhere`, `agent_hooks::build_listing_of`); naming another needs the pane's shell or a descendant, as a `cd` would (`control_commands.rs`'s `elsewhere`). Agents' `tasks new|finish|archive` go through the user's own flows (`agent_tasks.rs`, `task_requests::decide` with `agent_task_creation`/`agent_task_limit`, the brief at `task_requests::brief_path`). Messages between agents (`tasks send|reply`, `send_to_task`/`get_task_reply`) are `agent_messages.rs` over `impulse_kit::agents::task_messages`: a thread-local `Mailbox` of ids and states (kept for the run only; each answer's reply also saved per sending workspace in the repository's `.git/impulse/replies.json`, `task_messages::SavedReply` through `agent_messages::answer`, which `tasks reply` falls back to after a restart), `task_requests::decide_message` with `agent_task_messages` (`MessageSetting`, including `Always` with silent `ALWAYS_MESSAGES_PER_TURN = 50` circuit-breaker) and `Allowances` (in `"inbox"` mode requests queue concurrently in `AgentRequestQueue`; in `"modal"` mode one question up per window, `agent_messages::ask_next`) (allowed until quit or until the sending agent's session changes, `MESSAGES_PER_TURN` per turn the user starts before asking again; messages already queued fail once their allowance or `agent_task_messages` is gone, `agent_messages::drop_revoked`), and a `WaitGraph` every waiting call (`send --wait`, `tasks wait`, which waits for the first of several workspaces, `reply --wait`) enters through `WaitGraph::start`, which refuses a wait that would close a circle. Delivery, in `agent_messages::pump`: Pi's extension and opencode's plugin long-poll `impulse hook <agent> inbox` (`--ack` on the next call, unacknowledged ones taken back), Claude Code's and Codex's Stop hooks answer `hook_reply::block` with the messages (Codex's from the `[[hooks.Stop]]` the installer adds to config.toml), Antigravity's `hook_reply::agy_continue`, its reply the last `PLANNER_RESPONSE` of its transcript (`args::agy_transcript_reply`, read by impulse-cli), and any other agent, or an idle Claude Code or Codex, gets them typed in by `typing()` (never over a draft, `DraftGuard`; the toolbelt's Insert). The reply is the turn's last text (`last_assistant_message`, the extension's or plugin's `message`) at the first turn end after delivery. Impulse's own notes go through the same `Mailbox` (`Mailbox::add_note`: no question, no reply, kept as `State::Delivered` up to `KEEP_FINISHED`, not held back by `agent_task_messages`, gated by `agent_task_notifications` for hook lifecycle triggers): the panes `agent_messages::follow_task` lists (the agent that started a task, asked to finish it, or subscribed via `subscribe_task` / `impulse tasks subscribe`, cycle-checked by `would_create_follower_cycle` over `followers ∪ WaitGraph` with per-follower `FollowerEventMask`, and rehydrated after restart from `TaskRecord::requested_from`) hear on silent turn completion (with git delta + `last_assistant_message`), turn failure and unexpected exit (with mid-turn `pending_hook_notes` heads-ups), 6s-debounced `NeedsInput` (withdrawn on `InputResolved`), `Ready to finish` / failed Finish checks, async `wait: false` reply arrival, and when a task is archived (`tell_task_ended`) or restored (`tell_task_restored`), guarded by `TurnOrigin` loop-prevention invariants and `withdraw_notes` coalescing; `AgentEventLog` backs `poll_agent_events` (`impulse tasks events [--follow]`), and `wait_for_task` uses a 20s `starting_until` startup grace window plus event-driven (<50ms) channel wakeups that break early on `NeedsInput`. Agents see each other through hook replies (`agent_hooks.rs`, `impulse_protocol::agent_tools::hook_reply`): a session summary, notes about shared files (from `tasks::known_changes`: what's known, read again once it's a few seconds old, which an edit waits 300 ms for at most, never for a status of every worktree) and changed dependencies, and a question before merging a branch a task is still on (`impulse_kit::git::command_inspector::merged_refs`, by the task's folder as it is then: `tasks::read_snapshots`). Claude Code's subagents are followed per terminal (`AgentTracker::subagents`, `impulse_kit::agents::subagents::Subagents`, fed by `agent_hooks::follow_subagents` from SubagentStart/SubagentStop and the Agent tool's events): the toolbelt's Subagents menu, each subagent's own worktree listed in the sidebar unopened (`Workbench::follow_subagent_worktrees`, `Workspace::subagent`, the worktree from SubagentStart or `Subagents::worked_in`; gone with the worktree unless opened, and left out of the session file), a Stop whose `background_tasks` still holds subagents, or ones finished in the background but not reported to the agent, keeping the agent Working (`AgentHook::AwaitingSubagents`; a report waited for `subagents::REPORT_WAIT` after the turn ends, `TerminalView::schedule_report_wait`), Claude Code's hooks from an older Impulse pointed out once a run (`Workbench::check_claude_hooks`, and Pi's extension by `check_pi_extension`), and notes (`agent_hook_subagents`) when subagents share a checkout or edit the same file at once (`Subagents::launch_note`, `start_note`, `edited`; an edit over another's is denied once at PreToolUse, `Subagents::before_edit`, `hook_reply::deny`). opencode's subagents (its `subagent` tool, child sessions) come the same way from its plugin: server.js follows them (the session context hook, the event stream, the `subagents` RPC listing those still running when a turn ends) and its events stand for Claude Code's through `hook_events::subagent_event`; they never have worktrees of their own. Impulse never calls an AI model itself.
- **Platforms:** one codebase. Platform code sits behind `cfg(target_os = …)` and must still type-check for macOS from Linux (`scripts/check-macos.sh`). macOS vs Linux: window frame (AppKit's, with `app_owns_titlebar_drag`, vs client-side decorations in `window_frame.rs`), menus (menu bar vs the titlebar's menu button, `menus.rs`), notifications (`agent_notify::post`: Notification Center, `osascript` outside a bundle, vs `notify-send`), badge (`badge::update`: Dock tile vs Unity's LauncherEntry by `gdbus`), display options & OS appearance (`display_options.rs`: macOS `NSWorkspace`/`NSUserDefaults` + `NSWindow.appearance` sync via `sync_window_appearance` vs Linux XDG Desktop Portal `org.freedesktop.appearance` + GNOME `gsettings`). On Linux a second launch hands its request to the running app (`instance.rs`). Bundled icons and fonts are found by `resources.rs` (`$IMPULSE_RESOURCES`, `../share/impulse`, a bundle's `../Resources`, else the source tree) and served to GPUI as `icons/<name>.svg` (lucide) and `material/<file>.svg`.
- **Headless snapshots:** debug builds take `--impulse-snapshot <dir>` (`debug_snapshot.rs`): they open the window, run actions one after another (`dump=` writes state for the smoke checks; views add their own, such as `ReviewView::debug_action`, `EditorTab::debug_edit` and `debug_lsp`, and `markdown_view::debug_preview`), time frames (`frames=<label>:<kind>[:<count>]`, kinds `chrome`, `spinner`, `scroll`, `drag`, `hover`, `terminal`, `caret`, `typing`, `edit`, `wrap` and `run <command>`, printed and in the dump; judge them in a `--profile dev-app` build with the `snapshot` feature), write `window-<n>.png` and `snapshot.log` (with `overlay` lines from the dialogs' probes), and quit without saving the session or settings. Images come from ImageMagick's `import -window` on X11, and on macOS from GPUI's `Window::render_to_image` (the `snapshot` feature), with windows kept hidden. With `IMPULSE_SNAPSHOT_CHECK_KEPT=1` (Mac, through `run.py` and `capture.py` too) every action is followed by a check that views kept as drawn look as they do drawn afresh (`check_kept`); run the smoke scenarios with it after changing what the chrome or a pane shows. A new UI feature that the docs or smoke checks should reach needs an action there.
- **Themes:** TOML files in `impulse-kit/resources/themes/`, compiled in by `BUILTIN_THEMES` in `impulse_kit::theme` (39 built-in themes: 26 dark, 13 light; a new built-in theme is the TOML plus its entry there). User themes live in `impulse_kit::theme::user_themes_dir()` (`~/Library/Application Support/impulse/themes` on macOS, `$XDG_CONFIG_HOME/impulse/themes` on Linux) and hot-reload live via `theme_watch.rs` (`ThemeGeneration`). `Settings::effective_color_scheme(system_is_light)` resolves `color_scheme` vs `dark_color_scheme`/`light_color_scheme` for `appearance_mode` (`manual`/`system`), `theme::get_theme` resolves one into a `ResolvedTheme`; the chrome draws from `ChromePalette::new(theme, increase_contrast)`, GPUI Kit's own components from `kit_theme::apply` (deduplicated across windows by `AppliedThemeKey` / `ThemeFingerprint` over the full serialized `ResolvedTheme`), and syntax colors map as `impulse_kit::monaco_theme::theme_to_monaco` (checked against the fixtures) does.
- **Version:** the top-level `VERSION` file is the single source of truth. `scripts/release.sh` writes it into every workspace crate's version, and the binaries report `env!("CARGO_PKG_VERSION")`. Never version-bump by hand.
- **Error handling:** library crates return `Result`s with descriptive messages (`impulse_git::GitResult`/`OperationError`, `Result<_, String>` elsewhere) and never show UI. The app logs non-fatal issues with `log` (`env_logger`) and shows failures the user must see as toasts (`toasts::show`) or alerts.

## Scripts

**Always use the existing scripts for their intended tasks — do not replicate their steps manually.**

- **scripts/release.sh <version> [--push]** — the ONLY way to release. Without `--push` it builds, on any branch and from a clean tree, exactly what a release would ship at `<version>`, then puts the version files back: on macOS the signed, notarized `.dmg` (`scripts/package-macos.sh --sign --notarize --dmg`), on Linux the tarball and `.deb` (`scripts/package-linux.sh`), plus `dist/SHA256SUMS`. `--push` runs only on macOS, on `main` in step with `origin/main`: after the build it commits the bump of `VERSION`, `Cargo.lock` and every workspace crate's version (the binaries report `CARGO_PKG_VERSION`), tags, pushes, and creates the GitHub release with the disk image; publishing it runs `.github/workflows/release-linux.yml`, which builds the Linux packages on x86_64 and arm64 inside Ubuntu 22.04 (so they need glibc 2.35, not the runner's), the x86_64 Arch package from the same binaries in an Arch container, attaches them and adds their lines to `SHA256SUMS` (run it by hand with a tag to rebuild them, or with no tag to build the branch without publishing, as a dry run). Never run `gh release create`, `git tag`, or manual version edits.
- **scripts/vendor-highlight.sh** — refreshes `vendor/highlight` (highlight.js for the website's code blocks; pinned version and checksum).
- **scripts/vendor-lucide.sh** — copies the listed icons from the pinned lucide-static release (version and checksum, from the npm registry) into `vendor/lucide/` (add a name to its list for a new icon). An icon Lucide doesn't have goes in `assets/icons/impulse/` instead (listed in `OWN_ICONS` in `impulse-app/src/resources.rs`), out of this script's way.
- **scripts/sounds/make-notification-sound.py [output folder]** — synthesizes the notification sounds into `assets/sounds/`: `ack.wav` (the default: two upward chirps and a settled blip), `two-tone.wav` (a chirp up answered by one down) and `chime.wav` (two soft notes rising a fifth); 16-bit mono, peak -3 dBFS at most and no louder than the chime; standard library only, the same bytes every run. `impulse-app/src/notification_sound.rs` compiles them in (`Sound`) and sets the playback volume (`VOLUME`); rebuild the app after regenerating.
- **scripts/generate-icon-mapping.py <upstream-json> <output-json>** — regenerates `assets/icons/material/icon-mapping.json` (the file tree's icons, read by `impulse-app/src/file_icons.rs`) from upstream material-icon-theme.
- **scripts/build.sh [--dev] [--sign] [--notarize] [--dmg]** — builds Impulse for this platform: `--dev` the debug `impulse-app` and `impulse` CLI that capture.py and the smoke checks run (`cargo build -p impulse-app -p impulse-cli`, on the Mac with `--features impulse-app/snapshot`); no flags the release packages, `scripts/package-linux.sh` on Linux and `scripts/package-macos.sh` (with `--sign`, `--notarize` and `--dmg` passed on) on macOS.
- **scripts/build-site.py [--serve] [--check]** — builds impulse-terminal.app into `website/_site/` (homepage from `website/` including its real-app reels under `website/assets/reels/`, docs pages from `docs/*.md` with the sidebar following `docs/README.md`, changelog, and the lightweight 19-theme palette swatches in `assets/themes.js` read directly from `impulse-kit/resources/themes/*.toml`) and checks every docs link, anchor, image, and homepage media reference. `.github/workflows/website.yml` runs it and deploys to GitHub Pages on pushes to main; `--serve` rebuilds on every change. Needs `pip install -r website/requirements.txt`. See `website/README.md`.
- **scripts/docs/capture.py [name-prefix…]** — regenerates the user docs' screenshots (`docs/images/`) from the debug build's headless snapshot mode, inside a mock project and home built by `scripts/docs/make_demo.py` (its `XDG_RUNTIME_DIR` is `/tmp/impulse-demo-<uid>-<hash of the demo's path>`, as a worktree's own folder can be too deep for a socket's path); shots are defined in `scripts/docs/shots.py`. Build with `scripts/build.sh --dev` first (`target/debug/impulse-app`, or the binary in `IMPULSE_SNAPSHOT_APP`); on Linux it needs `DISPLAY` on an X server such as Xvfb. Shots are composed by `scripts/docs/imagetool.swift` on the Mac and its Pillow port `scripts/docs/imagetool.py` elsewhere, cropping to dialogs, the palette, the Agents menu and toasts from the rectangle the app reports (`overlay` lines in `snapshot.log`), as the app draws them inside its window; on the Mac the main window gets the inactive window buttons GPUI's off-screen images lack, from `scripts/docs/traffic-lights@2x.png`.
- **scripts/docs/reels.py [name-prefix…]** — regenerates the homepage's real-app micro-reels (`website/assets/reels/*.{mp4,webm,png}`) on macOS using the debug build's headless snapshot recorder (`record=start:<fps>` / `record=stop`, `type-draft=`, `type-palette=` in `impulse-app/src/debug_snapshot.rs`) and `ffmpeg` (compositing `scripts/docs/traffic-lights@2x.png` onto every frame). Build with `scripts/build.sh --dev` first.
- **scripts/frames.sh <folder> <action>…** — times the app's frames in the headless snapshot mode (`frames=<label>:<kind>[:<count>]`, `debug_snapshot::time_frames`) in a throwaway home: `scripts/frames.sh docs preview=agents.md sleep=1 'frames=open:run toggle_markdown_preview' frames=scroll:scroll`. Build with `cargo build --profile dev-app -p impulse-app --features impulse-app/snapshot` first (or name the binary in `IMPULSE_SNAPSHOT_APP`). Use it before and after a change to what's drawn.
- **scripts/spike/linux-shot.sh <out.png> [impulse-app args…]** — screenshots the app under Xvfb with software Vulkan (needs Xvfb, xdotool, ImageMagick, mesa-vulkan-drivers); `cargo build -p impulse-app` first.
- **scripts/package-linux.sh [--no-build]** — builds `impulse-app` and the `impulse` CLI in release mode and packages them for Linux into `dist/`: a tarball (`bin/`, and `share/impulse/` with the lucide and material icons and the bundled fonts the app reads at run time, plus a desktop entry and icon) and, with `dpkg-deb`, a `.deb` of the same tree under `/usr`, and with `makepkg` (Arch and its derivatives) a `.pkg.tar.zst` of it for `pacman -U`; both depend on the newest glibc symbol version the binaries use (read with `objdump`), so a too-old system refuses them. The app finds those files through `impulse-app/src/resources.rs` (`$IMPULSE_RESOURCES`, `../share/impulse` or a bundle's `../Resources` beside the executable, else the source tree).
- **scripts/package-macos.sh [--sign] [--notarize] [--dmg] [--no-build]** — builds `impulse-app` and the `impulse` CLI in release mode and bundles them into `dist/Impulse.app` (bundle ID `dev.impulse.Impulse`, the Swift app's, so it installs over it and keeps its settings): the app in `Contents/MacOS/Impulse`, the CLI in `Contents/Resources/bin/impulse` (found by `control_server::cli_path`, and where `impulse` reads the bundle's version), the icons and fonts in `Contents/Resources/` as `package-linux.sh` lays out `share/impulse/`, the Info.plist from `assets/macos/Info.plist.in`, signed with `assets/macos/Impulse.entitlements`, notarized and stapled, and with `--dmg` `dist/Impulse-<version>.dmg`. Signing and notarizing take the environment variables its header lists. `release.sh` runs it (through `build.sh` or directly); by hand it's for trying a release bundle.
- **scripts/check-macos.sh [cargo check args…]** — type-checks `impulse-app` for `aarch64-apple-darwin` from Linux, so code behind `cfg(target_os = "macos")` compiles before anyone builds on a Mac: stand-in `cc`/`ar` make the files C build scripts expect (nothing is linked) and an empty shader file stands in for GPUI's Mac-only shader step. Needs `rustup target add aarch64-apple-darwin`.
- **scripts/smoke/run.py [name-prefix…]** — smoke checks for a release, in the same headless mode and demo home: each scenario in `scripts/smoke/scenarios.py` drives the debug build through real use (edits and saves, the Markdown preview's selection, links and Run, commands in zsh, bash and fish, a shell's end closing its pane, the window resized, its tab strip and the keyboard under a dialog, fish's parse check keeping a bash script in the input bar, the `impulse` CLI, agent hooks, a fresh managed language-server install with trust, tasks from creation to Finish, Agent Integration installing the MCP server, opencode's plugin replacing opencode 1's plugin and MCP entry, its two halves driven by a stand-in opencode (`scripts/smoke/opencode-agent.mjs`; it and the pi scenario's stand-in Pi, `scripts/smoke/pi-agent.mjs`, need `node`), Pi's extension driven by a stand-in Pi (`scripts/smoke/pi-agent.mjs`, also `node`), Antigravity's hooks and MCP server driven by a stand-in agy (`scripts/smoke/agy-agent.mjs`, `node`) that reads every answer as strictly as agy, messages between agents delivered to the stand-in Pi and opencode through the inbox, Impulse's notes to the stand-in Pi once its tasks are landed, archived or restored, the MCP server asking for a task and an agent finishing its own, the window's MCP tools opening and closing workspaces and terminals and reading the editor's selection, Agent Activity and the Agents menu opened, under its button (with `own_frame`, in a window whose frame Impulse draws, which `run.py` gets from a bare X server), pinned, going to a blocked agent's terminal and clearing messages, session restore) and checks the state its actions dump (`dump=`) plus the files and git repositories they changed; the editor and lsp scenarios drive the editor with `edit=` and `lsp=`. Build with `scripts/build.sh --dev` first; results and window images are left in `target/smoke/<scenario>/`.

## Commits

One change per commit, its message `Area: what changed`, in a sentence (`Sidebar: a repository's header collapses its workspaces`), with the why in the body when it isn't obvious. Release commits are `Release vX.Y.Z`, made only by `scripts/release.sh`.

## History

Impulse was originally a Rust workspace with a GTK4 Linux frontend and most backend logic in Rust crates (`impulse-core`, `impulse-editor`) behind an 88-function FFI; the last release of that app (including the Linux app) is tag `v0.29.0`, and the golden fixtures were generated from it. It was then rewritten Mac-first in Swift (AppKit + SwiftUI, Monaco in WKWebView, a Rust terminal core behind a C FFI) through 0.36, and rewritten again in Rust on GPUI for macOS and Linux on the `rust` branch, which replaced the Swift app in October 2026. For the Swift app's behavior, read `impulse-macos/` at the commit before its removal (`git log --diff-filter=D -- impulse-macos/Package.swift`).
