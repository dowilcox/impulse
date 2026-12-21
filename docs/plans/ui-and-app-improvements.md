# UI and Application Improvement Plan

A review of Impulse's Rust/GPUI application and rendered UI after the Rust
migration, performance pass (`performance.md`), code review (`rust-review.md`),
and Antigravity (`agy`) integration.

Impulse's core foundation—native GPUI rendering, Warp-style command blocks,
integrated Review/History, worktree tasks, and multi-agent hooks/MCP—is already
fast and cohesive. The proposals below target the highest-impact gaps that
remain: multi-pane orientation, multi-agent and task ergonomics, chrome
duplication, search and review workflows, and UI scaling cliffs.

Items already tracked in [rust-remaining.md](rust-remaining.md) (such as
screen-reader live regions awaiting GPUI support) are not repeated except where
a broader UI fix naturally supersedes them.

---

## Priority Overview

| Priority | Area | Effort | Impact |
|---|---|---|---|
| **P0** | [1. Per-Pane Headers & Drag-to-Rearrange Splits](#1-per-pane-headers--drag-to-rearrange-splits) | Medium | High |
| **P0** | [2. Always-Available Brief & Agent Defaults in New Task](#2-always-available-brief--agent-defaults-in-new-task) | Small | High |
| **P0** | [3. Scalable Agent Integration Sheet](#3-scalable-agent-integration-sheet) | Small–Medium | High |
| **P0** | [4. Upgraded Agents Inbox & Live Inter-Agent Activity](#4-upgraded-agents-inbox--live-inter-agent-activity) | Medium | High |
| **P1** | [5. Project Search Overhaul (Grouping, Highlights, Regex, Globs)](#5-project-search-overhaul-grouping-highlights-regex-globs) | Medium | High |
| **P1** | [6. De-Duplicate Chrome & Make the Status Bar Interactive](#6-de-duplicate-chrome--make-the-status-bar-interactive) | Small–Medium | High |
| **P1** | [7. Editor Breadcrumbs & Symbol Path Bar](#7-editor-breadcrumbs--symbol-path-bar) | Medium | High |
| **P1** | [8. Review & History Ergonomics (In-Diff Find, Resizable Navigator, Range Compare)](#8-review--history-ergonomics-in-diff-find-resizable-navigator-range-compare) | Medium | High |
| **P1** | [9. Rich Agent Composer (Per-Pane Drafts, Mid-Text Mentions, Queuing)](#9-rich-agent-composer-per-pane-drafts-mid-text-mentions-queuing) | Small–Medium | Medium–High |
| **P2** | [10. Draggable Editor/Preview Divider & Scroll Sync](#10-draggable-editorpreview-divider--scroll-sync) | Small | Medium |
| **P2** | [11. Tab Strip Overflow, Disambiguation & Full Titlebar Drag](#11-tab-strip-overflow-disambiguation--full-titlebar-drag) | Small | Medium |
| **P2** | [12. Visual Polish: Changes Panel, Settings/Keybindings Layout & OKLCH Contrast](#12-visual-polish-changes-panel-settingskeybindings-layout--oklch-contrast) | Small | Medium |

---

## 1. Per-Pane Headers & Drag-to-Rearrange Splits

### Current behavior
- `workbench_panes.rs` (`Workbench::pane`) renders split panes with no header
  bar—only a 2pt accent line at the top of the focused pane and an opacity veil
  over inactive panes (`0.28`/`0.34`).
- `impulse-kit/src/chrome.rs` already defines `metrics::PANE_HEADER_HEIGHT = 28.`,
  but nothing uses it.
- In a 3-pane split (e.g., dev server terminal + shell + editor), the tab strip
  only shows the focused pane's title (`zsh 3`). You cannot tell what file an
  unfocused editor pane holds, whether it has unsaved changes, or which agent
  or directory an unfocused terminal pane belongs to without clicking into it.
- Rearranging panes inside a split tab or moving a pane to another tab requires
  context-menu commands; only whole tabs support drag-and-drop.

### Proposed design
- Render a compact **24pt pane header** automatically whenever `tab.panes.len() > 1`
  (with a setting to show always, only on splits, or never):
  - **Left**: surface icon (or agent status glyph), concise title (relative path
    for editors, agent name + state or abbreviated cwd for terminals), and
    dirty/attention indicator.
  - **Right** (visible on focus or hover): Zoom/Unzoom toggle, Split Right/Down,
    and Close Pane button.
- Support **drag-and-drop on pane headers**: dragging onto another pane shows
  translucent drop zones (left/right/top/bottom to re-split, center to swap);
  dragging onto the tab strip extracts the pane into its own tab.

### Key files
- `impulse-app/src/workbench_panes.rs` (`pane`, `layout_node`, `DividerDrag`)
- `impulse-kit/src/layout_tree.rs` (move/swap/insert-relative operations)
- `impulse-kit/src/settings.rs` (`pane_headers`: `"splits"` | `"always"` | `"never"`)

---

## 2. Always-Available Brief & Agent Defaults in New Task

### Current behavior
- `task_sheet.rs` (`TaskSheet`) already owns a `brief: Entity<TextareaState>`
  that saves the task brief and passes it as the agent's initial prompt.
- However, `task_sheet.rs:792` hides that field unless
  `self.agent_request.is_some() || !self.brief_text(cx).is_empty()`. When a
  user opens **New Task** (`tasks-new-task-sheet.png`) and picks an agent under
  `Start`, there is no prompt input—you must wait for worktree creation, setup
  script execution, and agent startup before typing your task prompt.
- `Start` always resets to `"Just a terminal"` instead of remembering the user's
  preferred agent.

### Proposed design
- Show the **Brief / Initial Prompt** textarea whenever an agent is selected in
  `Start` (and allow toggling it open even for `"Just a terminal"` as a saved
  task note).
- Add `@file` fuzzy mention completion inside the Brief textarea (reusing
  `impulse_git::file_index` + `impulse_kit::fuzzy` from `agent_composer.rs`) and
  allow `⌘↩` / `Ctrl+↩` to submit from inside the textarea.
- Remember the last-chosen `Start` option (or respect a `default_task_agent`
  setting) so launching parallel agent tasks takes a title + prompt + `⌘↩`.

### Key files
- `impulse-app/src/task_sheet.rs` (`TaskSheet::render`, `TaskSheet::loaded`)
- `impulse-kit/src/settings.rs` (`default_task_agent`)

---

## 3. Scalable Agent Integration Sheet

### Current behavior
- `agent_integration.rs` renders all `Agent::ALL` entries inside one horizontal
  `native_segmented` control where every segment is forced to
  `agent_segment_width(window)`.
- With Antigravity (`agy`) added, there are now **7 agents** (`Claude Code`,
  `Codex`, `opencode`, `Pi`, `Oh My Pi`, `Antigravity`, `Other`). On the MCP
  tab, 7 equal-width segments expand the dialog far beyond its original 660px
  footprint and will overflow narrower laptop viewports as more agents arrive.
- You cannot see at a glance which installed CLI agents have hooks or MCP
  configured—you have to click through each segment one by one.

### Proposed design
- Switch the Agent Integration dialog to a **two-column master–detail layout**
  matching `SettingsView`:
  - **Left column (~185px)**: vertical list of agents with a live status dot
    (`Installed` green, `Outdated` amber, `Not installed` muted) and a subtle
    `detected` badge when the binary is found on `PATH`.
  - **Right column**: the `Hooks | MCP Server` segmented switch, scope selector
    (when applicable), file path, diff preview, and `Install` / `Remove` button.
- Add an **"Install All Detected"** secondary action for one-click setup of
  every supported agent present on the user's machine.

### Key files
- `impulse-app/src/agent_integration.rs` (`AgentIntegration::render`, `Model`)
- `impulse-kit/src/agents/known_agents.rs` (PATH detection reuse)

---

## 4. Upgraded Agents Inbox & Live Inter-Agent Activity

### Current behavior
- The titlebar Agents popover (`agent_views.rs:640–840`, `agents-inbox.png`)
  shows `Agent · tab_title` (frequently `Claude Code · zsh` / `Codex · zsh`)
  and a single truncated subtitle. Two agents running in the same repository
  look nearly identical.
- The popover has no keyboard navigation (`↑/↓/↩`) and only exposes a `Review`
  button—no quick `Compose` or `Finish Task` action.
- Impulse has rich inter-agent infrastructure (`agent_messages.rs`: `Mailbox`,
  `WaitGraph`, `Allowances`, `held_for_draft`, plus subagent tracking in
  `agent_toolbelt.rs`), yet none of the inter-agent message history, pending
  waits, or cross-workspace subagents are inspectable in the UI.
- Minor polish bugs in `agent_views.rs`: the empty-state copy still omits Pi
  and Antigravity (line 820), and the `agent-inbox` tooltip hardcodes
  `"Next Agent Needing You"` instead of displaying the actual shortcut via
  `with_shortcut`.

### Proposed design
- **Richer inbox rows**:
  - Lead with **workspace/task name** (or brief snippet) + agent badge rather
    than `· zsh`, and show live diff stats (`+41 -9`) and turn count alongside
    elapsed time.
  - Add keyboard navigation (`↑/↓`, `↩` to jump, `R` to review, `M` to open
    composer) and inline hover actions (`Compose`, `Review`, `Finish`).
  - Fix the empty-state copy and shortcut tooltip.
- **Agent Activity / Messages drawer or tab** (opened from an `"Activity…"`
  footer link in the inbox or palette command):
  - Shows a chronological log of inter-agent messages (`from → to`, delivery
    status: delivered / waiting on draft / replied), active `WaitGraph` edges
    (`task-a waiting on task-b`), and running subagents across all workspaces,
    with click-to-focus on either pane.

### Key files
- `impulse-app/src/agent_views.rs` (`agent_inbox_button`, `inbox`, `inbox_body`)
- `impulse-app/src/agent_messages.rs` (read-only snapshot of recent messages & `WaitGraph`)
- `impulse-app/src/agent_toolbelt.rs` (shared subagent summary formatting)

---

## 5. Project Search Overhaul (Grouping, Highlights, Regex, Globs)

### Current behavior
- `search_panel.rs` (`workspaces-and-tabs-search-panel.png`) renders matches as
  a **flat list** where every match repeats the filename (`forecast.ts:17`,
  `forecast.ts:22`, `forecast.ts:34`) with **no directory path**—files sharing a
  name (`index.ts`, `mod.rs`) cannot be told apart.
- Matched text is **not highlighted** in search results unless Replace mode is
  expanded.
- Only `Aa` (Match Case) is available: no **Regex (`.*`)**, no **Whole Word
  (`ab`)**, and no **Include / Exclude file glob** filters (`*.rs`, `!tests/**`).
- The result list has no keyboard navigation (`↑/↓/↩`) from the search box and
  no way to exclude individual files/matches before clicking `Replace All`.

### Proposed design
- **File-grouped virtualized tree**: group matches under collapsible file
  headers (`forecast.ts` + muted `src` directory + match count pill), with
  compact 22pt match rows underneath (`17  export const forecastCache = ...`).
- **Always highlight matches**: reuse `project_replace` match spans to tint
  matched ranges in `p.accent` even when Replace is hidden.
- **Full search controls**: add `ab` (Whole Word), `.*` (Regex), and a
  collapsible `…` row for `Files to include` / `Files to exclude` globs, backed
  by `impulse-git/src/search.rs`.
- **Keyboard flow & selective replace**: `↓` from the query input moves into
  results (`↑/↓/↩` opens/previews), and hovering a file or match row offers `×`
  to dismiss it from the current `Replace All` set.

### Key files
- `impulse-app/src/search_panel.rs` (`SearchPanel`, `row`, `preview`)
- `impulse-git/src/search.rs` (`search_contents_until`: regex, whole-word, glob filters)
- `impulse-app/src/workbench_search.rs` (selective replace honoring dismissed items)

---

## 6. De-Duplicate Chrome & Make the Status Bar Interactive

### Current behavior
- On a standard terminal screen (`getting-started-window-tour.png`), identical
  git/folder state is shown up to **four times simultaneously**:
  - Branch (`feature/forecast-cache`): titlebar, terminal input bar chip, status
    bar, and terminal block headers.
  - Changed files (`5 +41 -9`): titlebar diff pill, terminal input bar chip,
    status bar, and sidebar workspace row.
  - Cwd (`~/Code/trailhead`): terminal input bar chip, status bar, and block
    headers.
  - Shell (`zsh`): tab title, terminal input bar chip, and status bar.
- Meanwhile, the terminal input bar + chip row consumes ~86px of vertical space
  at the bottom of every terminal pane.
- In `workbench_chrome.rs:2350–2390`, the editor status-bar items (`Spaces: 4`,
  `UTF-8`, `typescript`) are static `status_item` labels—clicking them does
  nothing.

### Proposed design
- **Adaptive / compact terminal input bar**:
  - Add a setting (`terminal_input_chips`: `"divergent"` | `"all"` | `"hidden"`).
    In `"divergent"` mode (recommended default), hide the input bar's `shell`,
    `cwd`, `branch`, and `diff` chips whenever they already match the active
    workspace/status bar—showing only *pane-specific* differences (e.g. a sub-cwd
    or sub-repo), last command exit code + duration, and the history button. When
    no chips need their own row, collapse the history button inline with the
    input box, reclaiming ~28px of terminal height.
- **Interactive status bar**:
  - Make `Spaces: 4` / `Tab Size: 4` open a quick menu (Change Indentation /
    Convert Indentation to Spaces or Tabs).
  - Add a clickable line-ending item (`LF` / `CRLF`) using `EditorTab::line_ending`.
  - Make the language indicator (`typescript`) clickable to override the buffer's
    syntax/LSP language mode for the session.

### Key files
- `impulse-app/src/terminal_input_bar.rs` (`input_bar`, `chip_row`)
- `impulse-app/src/workbench_chrome.rs` (`status_bar`)
- `impulse-kit/src/settings.rs` (`terminal_input_chips`)

---

## 7. Editor Breadcrumbs & Symbol Path Bar

### Current behavior
- `EditorTab` (`editor-overview.png`) renders only the editor canvas—there is no
  header or path bar. A file's relative directory (`src/lib/cache.ts`) and the
  enclosing symbol at the cursor (`TTLCache > get`) are never shown on screen
  unless you hover the tab or open the palette (`@`).

### Proposed design
- Add a toggleable **24pt breadcrumb bar** at the top of `EditorTab` (enabled by
  default, `editor_breadcrumbs` setting):
  - **Left**: clickable path segments (`src › lib › cache.ts`) where clicking a
    directory opens a sibling-file dropdown, followed by the enclosing symbol
    chain (`TTLCache › get`) fed from the existing LSP `documentSymbol` /
    `OutlineSymbol` data (clickable to jump to sibling symbols).
  - **Right**: subtle icon actions for the current file—Diff View toggle,
    Markdown/SVG Preview toggle (for previewable files), and Copy Relative Path.
- When combined with [1. Per-Pane Headers](#1-per-pane-headers--drag-to-rearrange-splits),
  in split tabs the pane header and breadcrumb bar merge into a single row so
  vertical height is never doubled.

### Key files
- `impulse-app/src/editor_tab.rs` (breadcrumb bar rendering & symbol tracking)
- `impulse-kit/src/document_symbols.rs` (cursor-to-enclosing-symbol lookup)
- `impulse-kit/src/settings.rs` (`editor_breadcrumbs`)

---

## 8. Review & History Ergonomics (In-Diff Find, Resizable Navigator, Range Compare)

### Current behavior
- **No in-diff search (`⌘F`) in Review**: `T` filters filenames in the navigator,
  but there is no way to search diff line contents across a large changeset.
- **Fixed navigator width**: `review_view.rs:42` hardcodes
  `NAVIGATOR_WIDTH = 250.0`. It auto-hides under 620px, but users cannot drag to
  widen it for deep paths or manually collapse it for wide side-by-side diffs.
- **Buried "Send Comments to Agent" loop**: in `review-overview.png`, sending
  written review comments to an active agent is hidden inside the small `💬 1`
  dropdown icon in the top-right toolbar.
- **Single-commit selection in History**: `history_view.rs:187` tracks only
  `selected: Option<String>`, so comparing two commits (`commitA..commitB`) is
  not possible from the graph.

### Proposed design
- **Attach `FindBar` to `ReviewView`**: wire `⌘F` / `F3` / `⇧F3` in Review to
  search across all loaded hunks, highlight matching spans, and scroll directly
  to matching rows (`ListState`).
- **Resizable & toggleable Review navigator**: add a sidebar-style resize handle
  (clamped `180..=420px`) and a header toggle button (`panel-left` icon) so
  split-diff reviews can use the full viewport width.
- **Prominent comment handoff**: when `scoped_comments > 0`, show a subtle
  accent pill in the Review header or bottom bar (`"Send 3 comments to Claude Code"`
  when an agent is in the workspace, or `"Copy 3 comments"` otherwise), keeping
  the dropdown for secondary options (`Clear All`, choosing another agent).
- **Two-commit compare in History**: `Shift`-click (or right-click → `"Compare
  with selected commit"`) selects a second commit and opens `older..newer` in a
  Review tab using `DiffScope::Range`.

### Key files
- `impulse-app/src/review_view.rs`, `impulse-app/src/review_view/navigator.rs`,
  `impulse-app/src/review_view/comments.rs`
- `impulse-app/src/find_bar.rs` (`FindHost` implementation for `ReviewView`)
- `impulse-app/src/history_view.rs`, `impulse-app/src/history_view/menu.rs`

---

## 9. Rich Agent Composer (Per-Pane Drafts, Mid-Text Mentions, Queuing)

### Current behavior
- `agent_composer.rs:89` stores drafts in a single global `thread_local! KEPT`
  shared across every terminal pane—switching from Agent A to Agent B carries
  Agent A's unfinished draft into Agent B's composer.
- `mention_query()` (`agent_composer.rs:32`) splits the full string on spaces
  from the end (`text.rsplit(' ').next()`), so `@file` autocomplete breaks if
  you edit mid-message or type `@` right after a newline.
- When an agent is `Working`, there is no explicit `"Queue for next turn"`
  option in the composer even though `agent_messages.rs` already knows how to
  deliver messages cleanly via hooks or when idle.

### Proposed design
- Key saved drafts by terminal `agent.id` (keeping sent-message history shared
  across panes).
- Pass the editor's current cursor byte offset into `mention_query(text, cursor)`
  so `@` mentions work anywhere in multi-line prompts, including immediately
  after `\n`, `(`, or `[`.
- When the target agent is `Working`, offer a **"Queue"** action (e.g., `⇧⌘↩` or
  toolbar button) that enqueues the prompt for automatic delivery at the end of
  the current turn, with a visible queued-message badge in the toolbelt (and
  cancel/edit).
- Support pasting or dragging image files into the composer (inserting their
  file paths, matching `CommandEditorEvent::PasteOther` in `terminal_input_bar.rs`).

### Key files
- `impulse-app/src/agent_composer.rs` (`KEPT`, `mention_query`, `accept_mention`, `AgentComposer::render`)
- `impulse-app/src/agent_messages.rs` (self-pane user queue delivery)

---

## 10. Draggable Editor/Preview Divider & Scroll Sync

### Current behavior
- `workbench_panes.rs:318–347` (`Workbench::editor_pane`) renders side-by-side
  Markdown/SVG preview with hardcoded `w(relative(0.5))` halves and a 1px gap
  with no hairline or drag handle. In `editor-markdown-preview.png`, code lines
  clip right up against the preview edge with no way to give either side more
  room.
- Scrolling the Markdown source editor does not scroll the rendered preview.

### Proposed design
- Store a `preview_ratio: f32` (default `0.5`, clamped `0.2..=0.8`) on
  `EditorTab` (or persisted in settings) and place the same 1pt hairline + 7px
  deferred resize grip between the editor and `MarkdownPreview` (double-click
  resets to `0.5`).
- Map Markdown block source line ranges from `comrak` (`impulse-kit/src/markdown_blocks.rs`
  / `markdown_page.rs`) so scrolling the editor smoothly tracks the
  corresponding block in `MarkdownPreview` (with a toggleable lock icon in the
  preview corner).

### Key files
- `impulse-app/src/workbench_panes.rs` (`editor_pane`)
- `impulse-app/src/editor_tab.rs`, `impulse-app/src/markdown_view.rs`
- `impulse-kit/src/markdown_blocks.rs`, `impulse-kit/src/markdown_page.rs`

---

## 11. Tab Strip Overflow, Disambiguation & Full Titlebar Drag

### Current behavior
- `workbench_chrome.rs:880–1170`: when many tabs are open, `tab_scroll` scrolls
  horizontally with no visual cue that tabs are hidden off-screen and no
  one-click tab list button.
- Two open files with the same basename (e.g., `src/api/mod.rs` and
  `src/ui/mod.rs`) render identical tab labels (`mod.rs`, `mod.rs`).
- As noted in `rust-remaining.md`, window dragging in the titlebar relies on
  sibling spacer divs (`drag_area` / `drag_region`), leaving vertical margins
  above/below controls and small gaps between tabs undraggable.

### Proposed design
- **Overflow cues**: render subtle edge-fade gradients when `tab_scroll` has
  off-screen tabs on the left or right, plus a compact `chevron-down` button at
  the end of the strip that opens the `t:` tab picker (or a dropdown menu of
  all workspace tabs with attention/dirty dots).
- **Automatic basename disambiguation**: compute shortest unique trailing path
  segments for open editor tabs in the same workspace (e.g. `api/mod.rs`,
  `ui/mod.rs`), rendering the parent segment in `p.text_tertiary`.
- **Full-bleed titlebar drag layer**: move `window_frame::drag_area` to an
  `absolute().inset_0()` background element behind the titlebar row (stopping
  mouse-down propagation on interactive controls) so every non-button pixel of
  the 40pt titlebar drags and double-click-zooms cleanly on macOS and Linux.

### Key files
- `impulse-app/src/workbench_chrome.rs` (`titlebar`)
- `impulse-app/src/window_frame.rs` (`drag_area`, `drag_region`)

---

## 12. Visual Polish: Changes Panel, Settings/Keybindings Layout & OKLCH Contrast

### Current behavior
- **Radio icons on independent checkboxes**: in `changes_panel.rs:1815–1842`
  (`git-changes-panel.png`), `Amend`, `Sign-off`, and `Skip hooks` use circular
  `circle` / `circle-check` icons instead of `ChromeCheckbox::small()`, making
  independent toggles look like mutually exclusive radio buttons.
- **Disappearing Changes count**: in `workbench_chrome.rs:2010–2050`
  (`getting-started-window-tour.png`), when the sidebar is at its default 260px
  width and `Files` is selected, `DockSegmentedTabs` drops the `"Changes 5"`
  label to an icon-only button—so the changed-file count disappears completely
  until you switch to `Changes`.
- **Left-pinned wide tool tabs**: in `settings_view.rs:783–789` and
  `keybindings_view.rs:765–772` (`settings-and-themes-settings-tab.png`,
  `settings-and-themes-keyboard-shortcuts.png`), `max_w(px(820.))` /
  `max_w(px(860.))` sit flush left with wide empty space on the right on large
  displays. Keyboard Shortcuts also lacks category jump links and a `"Modified /
  Conflicts only"` filter toggle.
- **Linear sRGB surface & contrast derivation**: `impulse-kit/src/chrome.rs`
  computes `ChromePalette` surfaces via linear sRGB `mix()` and a single `0.4`
  luminance cutoff for `readable_text`. In light themes such as Harbor
  (`settings-and-themes-harbor.png`), `text_tertiary` sits close to the
  readability edge against `chrome` and `panel`.

### Proposed design
- Replace `ChangesPanel::toggle_chip`'s circle icons with `ChromeCheckbox::new(...)
  .small()`, matching `TaskSheet` and `FinishTask`.
- Render a compact numeric badge (or dot + count) on the `Changes` sidebar
  segment icon even when text labels collapse to `Labels::Selected` or
  `Labels::None`.
- Center the content column (`mx_auto()`) in `SettingsView` and
  `KeybindingsView`, and give `KeybindingsView` a left category sidebar +
  `"Only modified"` / `"Only conflicts"` filter chips matching `SettingsView`.
- Upgrade `ChromePalette` surface and text derivation in `impulse-kit/src/chrome.rs`
  to perceptual OKLCH lightness stepping, and add a unit test in `impulse-kit`
  asserting WCAG AA contrast ratios (`>= 4.5:1` for primary text, `>= 3.0:1`
  for secondary/UI icons) across all 19 built-in themes (both normal and
  `Increase Contrast` variants).

### Key files
- `impulse-app/src/changes_panel.rs` (`toggle_chip`)
- `impulse-app/src/workbench_chrome.rs` (`panel_header`)
- `impulse-app/src/settings_view.rs` (`content`)
- `impulse-app/src/keybindings_view.rs` (`render`)
- `impulse-kit/src/chrome.rs` (`ChromePalette::from_theme` + contrast tests)

---

## Suggested Rollout

1. **Phase 1 — Quick Wins (high signal, low risk)**
   - Always-available Brief + last-agent default in `TaskSheet` (#2)
   - Scalable two-column Agent Integration dialog (#3)
   - Per-pane drafts + cursor-aware `@` mentions in `AgentComposer` (#9)
   - Draggable editor/preview divider (#10)
   - Changes panel checkboxes, persistent Changes badge, centered Settings/Keybindings, and OKLCH contrast tests (#12)
2. **Phase 2 — Core Workflow Upgrades**
   - Project Search grouping, match highlights, regex/whole-word/glob filters (#5)
   - Adaptive/compact terminal input chips + interactive status bar (#6)
   - Tab overflow indicators, duplicate-name disambiguation, and full titlebar drag (#11)
   - Review in-diff Find, resizable navigator, prominent "Send comments to agent", and History two-commit compare (#8)
3. **Phase 3 — Major Layout & Orchestration Features**
   - Per-pane headers with drag-to-rearrange splits (#1) merged cleanly with Editor breadcrumbs (#7)
   - Upgraded Agents Inbox + Live Inter-Agent Activity / WaitGraph view (#4)
