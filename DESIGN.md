---
name: "Impulse"
version: "2.0.1"
colors:
  # Primary theme: Nord (Impulse default dark theme — exact ChromePalette OKLCH derivation)
  chrome: "#1d232e"
  panel: "#222834"
  content: "#282e3a"
  raised: "#333946"
  overlay: "#2e3441"
  hairline: "#404651"
  hairlineStrong: "#525762"
  text: "#eceff4"
  textSecondary: "#c8d0df"
  textTertiary: "#95a2b8"
  textOnAccent: "#14141a"
  accent: "#88c0d0"
  success: "#a3be8c"
  warning: "#ebcb8b"
  danger: "#e38992"
  info: "#8cb0d4"
  working: "#cc9ec4"
  attention: "#dc9a85"
  # Companion default light theme: Harbor
  lightChrome: "#edeff2"
  lightPanel: "#f2f4f7"
  lightContent: "#f8fafd"
  lightRaised: "#e9ebee"
  lightOverlay: "#ffffff"
  lightHairline: "#d6d9de"
  lightHairlineStrong: "#bfc3c9"
  lightText: "#222935"
  lightTextSecondary: "#4d5662"
  lightTextTertiary: "#565f69"
  lightTextOnAccent: "#ffffff"
  lightAccent: "#924b1c"
  lightSuccess: "#0c6a3c"
  lightDanger: "#ac3131"
  lightInfo: "#3959a6"
  lightWorking: "#503975"
  lightAttention: "#944404"
typography:
  ui:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "13px"
    fontWeight: 400
  uiMedium:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "13px"
    fontWeight: 500
  sectionHeading:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "18px"
    fontWeight: 600
  sectionLabel:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "11px"
    fontWeight: 600
  meta:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "12px"
    fontWeight: 400
  micro:
    fontFamily: "Inter, -apple-system, BlinkMacSystemFont, sans-serif"
    fontSize: "11px"
    fontWeight: 500
  mono:
    fontFamily: "JetBrains Mono, ui-monospace, SFMono-Regular, monospace"
    fontSize: "14px"
    fontWeight: 400
  monoSmall:
    fontFamily: "JetBrains Mono, ui-monospace, SFMono-Regular, monospace"
    fontSize: "12px"
    fontWeight: 400
rounded:
  sm: "4px"
  md: "6px"
  lg: "8px"
  full: "9999px"
spacing:
  xxs: "2px"
  xs: "4px"
  sm: "6px"
  md: "8px"
  lg: "12px"
  xl: "16px"
  xxl: "24px"
layout:
  titlebarHeight: "40px"
  trafficLightInset: "78px"
  activityRailWidth: "40px"
  leftDockDefaultWidth: "272px"
  drawerHeaderHeight: "36px"
  paneHeaderHeight: "28px"
  tabHeight: "28px"
  rowHeight: "24px"
  workspaceRowHeight: "26px"
  statusBarHeight: "32px"
  iconSmall: "12px"
  icon: "14px"
  iconLarge: "16px"
components:
  buttonPrimary:
    background: "{colors.accent}"
    color: "{colors.textOnAccent}"
    borderRadius: "{rounded.md}"
    padding: "4px 10px"
  buttonPrimaryDisabled:
    background: "{colors.raised}"
    color: "{colors.textTertiary}"
    border: "1px solid {colors.hairline}"
    borderRadius: "{rounded.md}"
    padding: "4px 10px"
  buttonSecondary:
    background: "{colors.raised}"
    color: "{colors.text}"
    border: "1px solid {colors.hairlineStrong}"
    borderRadius: "{rounded.md}"
    padding: "4px 10px"
  buttonDanger:
    background: "{colors.danger}"
    color: "{colors.textOnAccent}"
    borderRadius: "{rounded.md}"
    padding: "4px 10px"
  tabActive:
    background: "{colors.raised}"
    color: "{colors.text}"
    borderRadius: "{rounded.md}"
    height: "{layout.tabHeight}"
  input:
    background: "{colors.chrome}"
    color: "{colors.text}"
    border: "1px solid {colors.hairlineStrong}"
    borderRadius: "{rounded.md}"
  keycap:
    background: "{colors.raised}"
    color: "{colors.textTertiary}"
    border: "1px solid {colors.hairline}"
    borderRadius: "{rounded.sm}"
  overlayModal:
    background: "{colors.overlay}"
    border: "1px solid {colors.hairlineStrong}"
    borderRadius: "{rounded.lg}"
---

# Impulse Design System

## Overview

**Impulse** is a native desktop terminal IDE for macOS and Linux built in Rust with GPUI. It unifies Warp-style terminal command blocks, a code editor, git diff review and commit history, and multi-agent task orchestration in one calm, keyboard-first workbench.

Its visual personality is **precision instrument, not web dashboard**:
- **Content leads, chrome recedes.** The terminal grid, editor, diff, and history views sit on the clearest primary surface (`content`), while the titlebar, sidebar, and status bar step down into quieter recessed surfaces (`panel` and `chrome`).
- **Flat, hairline-structured density.** Regions are separated by crisp `1px` hairlines rather than drop shadows, floating cards, or heavy padding.
- **Semantic color restraint.** Neutral slate surfaces carry almost all chrome; hue is reserved for meaningful state (active focus, agent status, git diffs, syntax highlighting, command exit status).
- **Theme-agnostic color math.** Every built-in theme (39 dark and light themes) derives its entire chrome palette perceptually in OKLCH space (`impulse-kit/src/appearance/chrome.rs`) and automatically enforces WCAG AA contrast (`>= 4.5:1` for primary and semantic text on every surface).

---

## Colors

### Surface & Chrome Architecture

Surfaces are ordered by visual prominence rather than z-index alone:

| Token | Role | Nord (Default Dark) | Harbor (Default Light) | Harbor Dark |
|---|---|---|---|---|
| `chrome` / `window` | Titlebar, tab strip background, status bar | `#1d232e` | `#edeff2` | `#111721` |
| `panel` | Left sidebar dock, secondary headers, table heads | `#222834` | `#f2f4f7` | `#151b26` |
| `content` | Primary workspace: terminal, editor, diff, settings | `#282e3a` | `#f8fafd` | `#1b212c` |
| `raised` | Active tab, secondary buttons, segmented active pill, chips | `#333946` | `#e9ebee` | `#262c37` |
| `overlay` | Command palette, popovers, dropdown menus, dialogs, toasts | `#2e3441` | `#ffffff` | `#212732` |
| `hairline` | Structural `1px` dividers between panes, panels, blocks, rows | `#404651` | `#d6d9de` | `#333944` |
| `hairlineStrong` | Input borders, button borders, modal outlines, window border | `#525762` | `#bfc3c9` | `#454c57` |

### Text Hierarchy

| Token | Role | Nord (Default Dark) | Harbor (Default Light) | Harbor Dark |
|---|---|---|---|---|
| `text` | Primary labels, active items, headings, body (`>= 4.5:1`) | `#eceff4` | `#222935` | `#e6ecf5` |
| `textSecondary` | Inactive tab labels, metadata, branch names, descriptions (`>= 3.5:1`) | `#c8d0df` | `#4d5662` | `#b2bfd1` |
| `textTertiary` | Placeholders, timestamps, keycaps, section overlines, line numbers (`>= 3.0:1`) | `#95a2b8` | `#565f69` | `#8c9bb0` |
| `textOnAccent` | Foreground text on solid `accent` fills (`>= 4.5:1`) | `#14141a` | `#ffffff` | `#14141a` |

### Accent, Semantic & Agent Status

| Token | Meaning | Nord (Default Dark) | Harbor (Default Light) | Harbor Dark |
|---|---|---|---|---|
| `accent` | Primary action, active focus ring, selected match highlights, cursor | `#88c0d0` | `#924b1c` | `#e69a63` |
| `success` | Passing command (`✓`), git additions (`+41`), clean checks | `#a3be8c` | `#0c6a3c` | `#6fd199` |
| `warning` | Warnings, modified markers, caution badges | `#ebcb8b` | `#924b1c` | `#eab066` |
| `danger` | Failed command (`× 1`), git deletions (`-9`), destructive actions, errors | `#e38992` | `#ac3131` | `#f27c7c` |
| `info` | Links, informational badges, git renames, syntax functions | `#8cb0d4` | `#3959a6` | `#85a8f0` |
| `working` | Active/running agent spinner and live work state | `#cc9ec4` | `#503975` | `#b89ce8` |
| `attention` | Agent waiting for user input (`1 waiting`, `1 needs you`, orange dot) | `#dc9a85` | `#944404` | `#e89c5a` |

### Interactive Tints

Interactive states are derived as subtle alpha overlays rather than opaque grays:
- **Hover:** `text` at `7%` opacity (dark) / `6%` opacity (light).
- **Pressed:** `text` at `12%` opacity (dark) / `10%` opacity (light).
- **Selection (list rows / active workspace):** `accent` at `18%` opacity (dark) / `14%` opacity (light).
- **Selection Strong (focused selection / command palette active row):** `accent` at `24–30%` opacity, clamped automatically so `text` maintains `>= 4.5:1` contrast.
- **Focus Ring:** `accent` at `75%` opacity (`1px` or `2px` crisp outline).
- **Accent Soft (pills, comment action button, inline highlights):** `accent` at `16%` opacity with `accent` border/text.
- **Increase Contrast mode:** Automatically strengthens hairlines, deepens selection tints, and raises secondary/tertiary text targets to `>= 4.5:1`.

---

## Typography

Impulse uses a strict two-family type system:

1. **UI Chrome (`Inter`):** Used for all window chrome, sidebar rows, tabs, menus, buttons, command palette, dialogs, settings, and status bar.
2. **Code & Terminal (`JetBrains Mono`):** Used for terminal output, command input bar, code editor, unified/split diffs, git SHAs, settings keys, line numbers, and monospace badges. Ligatures are enabled by default in the editor.

### Type Scale

| Role | Family | Size | Weight | Notes |
|---|---|---|---|---|
| View / Settings Title | Inter | `18px` | `600` (Semibold) | Top of Settings or detail panes |
| Panel / Inspector Heading | Inter | `14px` | `600` (Semibold) | Agent inspector headers, sheet titles |
| UI Body / Row Label | Inter | `13px` | `400`–`500` | Default UI size across tabs, lists, buttons, palette |
| Secondary Row / File Name | Inter | `12px` | `400`–`500` | File tree, status bar, metadata, diffs header |
| Segmented Control / Chip | Inter | `11.5px` | `500`–`600` | `Unified \| Split`, compact pills, badges |
| Overline / Section Header | Inter | `11px` | `600` (Semibold) | Uppercase tracked (`0.05em`), e.g. `FONT`, `INDENTATION`, `DISPLAY` |
| Editor & Terminal Code | JetBrains Mono | `14px` | `400` | Default monospace size (`editor` and `terminal`) |
| Inline Code / Diff Metadata / Keys | JetBrains Mono | `12px` | `400` | Diff hunk headers `@@ -1,6 +1,8 @@`, setting keys (`font_family`), ports (`:3000`) |

- Use **tabular numerals** (`font-variant-numeric: tabular-nums`) for line numbers, diff counts (`+41 -9`), durations (`398ms`), ports (`:3000`), and turn/file counters (`0/5 viewed`).
- Never mix extra display or serif fonts into the workbench.

---

## Layout & Spacing

Impulse is a full-viewport desktop workbench (`1280×800` default design canvas; minimum usable width ~`900px`):

```text
+-----------------------------------------------------------------------------+
| Titlebar (40px, chrome)                                                     |
| [macOS 78px] [Sidebar] [Workspace / Branch ↑2] [• :3000] [Tabs...] [+] [Agents] [Search ⇧⌘P] [Diff 5 +41 -9] |
+----+------------------+-----------------------------------------------------+
|40px| Drawer (272px,   | Main Workspace (flex-1, content)                    |
|Rail| panel)           | +-------------------------------------------------+ |
|    | 36px Header      | | Pane/Breadcrumb Header (28px, • App :3000 ↗)    | |
| ◫  | - Workspaces     | +-------------------------------------------------+ |
| ▤  |   hero + list OR | | Active Surface:                                 | |
| ⎇⁵ | - Files (filter  | | Terminal (blocks + bottom input bar w/ ↵ run)   | |
| ↺  |   + tree) OR     | | Editor (breadcrumbs + code [+ Markdown/Mermaid])| |
| ⌕  | - Git Changes OR | | Review / Diff (Staged/Uncommitted + comments)   | |
| 🤖¹| - Git History OR | | History (branch graph + commit diff)            | |
|    | - Search (All ws)| | Agent Activity (master-detail + inspector)      | |
| ⚙  | - Activity Scope | | Settings & Appearance Studio (39 themes)        | |
+----+------------------+-----------------------------------------------------+
| Unified Bottom Bar (32px, chrome)                                           |
| [Agent/Shell status | Cwd | Shell]        [Compose / Review Turn / Turns]   |
|                                        or [Split / History / Start Agent]   |
+-----------------------------------------------------------------------------+
```

### Key Dimensions & Spacing Rules

- **Base spacing scale:** `2px`, `4px`, `6px`, `8px`, `12px`, `16px`, `24px`.
- **Fixed chrome heights:**
  - Titlebar: `40px` (macOS reserves `78px` on the left for traffic lights; Linux puts a hamburger menu on the left and window controls on the right).
  - Tab pill: `28px` height, `6px` corner radius, `2px` bottom `accent` border on active tab.
  - Dedicated drawer header: `36px` height (`UPPERCASE` tracked label + workspace pill badge + contextual actions).
  - Pane / breadcrumb header: `28px` height (`p.panel` subtle tint + `1px` bottom hairline + clickable `• App :PORT ↗` launcher pill + split icon).
  - Unified bottom bar (status bar): `32px` height, `1px` top hairline.
- **Left dock:** Far-left `40px` **Activity Rail** (`chrome` surface) + resizable `272px` default **Dedicated Drawer** (`panel` surface).
  - Rail modes: **Workspaces & Agent Tasks** (`layers`), **Files** (`folder-tree`), **Git Changes** (`git-branch` + count badge), **Git History** (`history`), **Search** (`search`), **Agent Activity** (`bot` + `attention` waiting badge), and bottom **Settings** (`settings`).
  - Files & Search drawers anchor a compact **Agent & App Context Footer** (`• :3000 by agent · N tasks` + clickable `N waiting` pill) at the bottom.
- **Icons:** Lucide outline icons (`1.5px` stroke visual weight) at `12px` (`ICON_SMALL`), `14px` (`ICON` default), and `16px` (`ICON_LARGE`). File tree uses crisp `14px` Material file-type icons.
- **Truncation priority:** Workspace and branch names gracefully truncate (`fea...che`) before sibling action pills, diff badges, or agent counters ever wrap or disappear.

---

## Elevation & Depth

Impulse uses **tonal layering + `1px` hairlines** instead of Material/web card elevation:

- **Level 0 — Recessed Chrome (`chrome`, `panel`):** Titlebar, status bar, sidebar dock. No shadows. Separated from `content` by a `1px solid hairline` border.
- **Level 1 — Content Surface (`content`):** Terminal, code editor, diff viewer, settings pane. Edge-to-edge inside its pane with `0px` outer margin.
- **Level 2 — Raised Controls (`raised`):** Active tabs, secondary buttons, segmented control active segment (`shadow_xs` subtle lift only), hover tracks.
- **Level 3 — Floating Overlays (`overlay`):** Command palette, context menus, popovers, dialogs, sheets, toasts. Framed with `1px solid hairlineStrong`, `8px` radius, and `shadow_lg` (soft ambient shadow). On Linux, modal dialogs dim the backdrop with `rgba(0, 0, 0, 0.30)`; on macOS, sheets float cleanly without heavy backdrop dimming.

---

## Shapes

Restrained, crisp corner geometry throughout:

- **`0px` (Square):** Full-bleed panes, command blocks, diff hunk headers, status bar, sidebar dock, setting list rows.
- **`4px` (`RADIUS_SMALL`):** Keycaps (`⇧⌘P`, `⌘D`), small chips, badges, inline inputs, segmented control items, scrollbars, checkboxes.
- **`6px` (`RADIUS`):** Tabs, buttons, sidebar selection rows, search bars, command input box, dropdown triggers, inline review comment cards.
- **`8px` (`RADIUS_LARGE`):** Command palette, modal dialogs, popovers, context menus, toasts.
- **`9999px` (Full pill):** Toggle switch tracks/thumbs and tiny numeric/attention dots (e.g., orange `1` agent-waiting badge).

---

## Motion & Micro-interactions

- **Fast and utilitarian:** State transitions (hover, selection, focus, tab switch) are immediate or ultra-brief (`<= 120ms` ease-out). No spring/bounce physics or decorative animations.
- **Activity indicators:** Working agents and running commands show a smooth rotating thin arc/ring spinner (`working` purple or `accent`); waiting/attention states use a calm solid dot or icon badge in `attention` amber/orange—never frantic flashing.
- **Reduce Motion:** Respects macOS and Linux OS Reduce Motion preferences by disabling continuous animations and transitions.

---

## Voice & Content Strategy

- **Direct, technical, concise:** Labels use plain developer terminology (`Uncommitted changes`, `Review · trailhead`, `Search or run a command`, `Only changed settings`, `Open settings.json`).
- **Sentence case** for UI labels, buttons, menu items, and tooltips (`Split Right`, `Copy 1 comment`, `Review Turn`, `Insert spaces instead of tabs`). Uppercase is used **only** for `11px` settings group overlines (`FONT`, `INDENTATION`, `DISPLAY`).
- **Calm operational phrasing for agents:** Use human-readable states (`1 waiting`, `1 needs you`, `Waits for your answer`, `2 subagents running`, `Finished`, `Working`) paired with concrete context (tool name, command, workspace, elapsed time, diff delta).
- **Always pair numbers with meaning:** `+41 -9`, `5 +41 -9`, `0/5 viewed`, `× 1 · 398ms`, `↑2`.

---

## Components

### 1. Titlebar (`40px`)
- Sits on `chrome` with a `1px` bottom `hairline`.
- **Left cluster (aligned with sidebar width when open, hugs content when closed):** Sidebar toggle (`28×28`, `6px` radius), a **Unified Workspace / Branch Breadcrumb Pill** (`28px` height, `6px` radius, `panel` background, `1px` `hairline` border, `260px` max-width) containing the workspace icon in `accent`, medium `13px` workspace name (clicks to switch workspace), `/` separator in `textTertiary`, and monospace `12px` branch name + optional sync count (`↑2`, clicks to switch branch), plus a separate listening port pill (`• :3000`) when a dev server is active.
- **Tab strip (aligned with the main content column):** Horizontal tabs (`28px` height, `6px` radius, `260px` max label width). Active tab uses `raised` background, `13px` medium `text`, and a `2px` bottom `accent` bar; active regular terminal tabs tint their `terminal` icon in `accent`, and working agent tabs show their working ring and append compact elapsed time (`Antigravity (4m)`). Followed by `28×28` `+` (new tab) and `⌄` (tab overflow dropdown, shown when >1 tab).
- **Right cluster (harmonized `28px` framed pills on `panel` + `1px` `hairline`):**
  - **Agents status pill:** Combined live status segments separated by `·` (e.g., `[dot] N waiting · [ring] N working · N finished` in tabular numerals), hidden when no agents are waiting, working, or finished (unless its popover is open).
  - **Command Palette trigger pill:** `Search or run a command` + right-aligned `⇧⌘P` keycap (`raised` + `1px hairline`, `4px` radius); collapses to icon-only in narrow windows.
  - **Git diff summary pill:** `file-diff` icon + changed file count + `+41` in `success` + `-9` in `danger` in `12px` monospace tabular figures.

### 2. Left Sidebar Dock (`40px` Activity Rail + `272px` Drawer)
- Sits on `panel` with `1px` right `hairline`.
- **Workspaces drawer (Active Focus & Compact List):**
  - `36px` header (`WORKSPACES` uppercase tracked label + tabular total count on the left; compact `+ New Task` secondary button on the right). No permanent search filter box or idle summary strip below the header.
  - **Active Workspace Hero Card (pinned at top of scrollable body):**
    - `RADIUS` (`6px`) frame with `accent` 10% tint background and `accent` 40% border.
    - Single-line header row (`px(8.) py(7.)`) with a crisp `2px` leading `accent` edge bar on the header row itself (never down the nested tray), workspace icon (`folder-git-2` / `folder` / `square-terminal`) in `accent`, truncating workspace name (`13px` medium `text`), and right-aligned optional port pill (`:3000`), behind count (`↓2`), git diff delta (`+41 -9`), and monospace branch name (`11.5px` `textSecondary`, or `follows tab` for Scratch). When explicitly collapsed, shows a compact `chevron-right` expand button; when expanded, keeps the header clean with Collapse/Expand in the right-click menu.
    - **Nested Active Sessions & Child Tasks Tray** (`border-t hairline`, `chrome` 60% background, `4px` padding): compact single-line agent rows (focused row uses `raised` fill + `text`, inactive uses transparent + `hover`; Done shows `6px` `success` dot + `agent · summary` + tabular turns/`finished`; Working shows `working_ring` + concise title + elapsed; Needs-you keeps `attention` dot + headline + inline primary `Answer` button; Idle shows `bot` + name + `idle`), nested sibling worktree tasks with status/diff/`Finish` action, and open tab rows (active tab uses `raised` fill + `text`).
  - **`SWITCH WORKSPACE` compact single-line list (`12px` below Hero Card, hidden when 0 other workspaces):**
    - Uppercase tracked `SWITCH WORKSPACE` header with right-aligned monospace tabular count of other workspaces.
    - Borderless single-line `28px` rows (`hover:bg(hover)`): clean workspace name (`12.5px` `textSecondary`, `text` on hover) with a minimal leading live indicator only when non-idle (`6px` `attention` dot or `working_ring`), and right-aligned trailing metadata (`attention` count pill if waiting > 0, else monospace branch name, else tabular tab count for non-git folders and Scratch). Expanded inactive git repositories indent their child worktree tasks underneath as compact single-line rows (`git-branch` icon + task name + branch/status).
  - Bottom `New Workspace` secondary button.
- **Files / Changes / History / Search drawers:**
  - `36px` dedicated header + workspace pill badge + contextual actions (Files: new file, new folder, collapse all, refresh; Changes: ahead/behind + `•••` menu + branch subheader with `+N -N` + `STAGED`/`CHANGES`/`UNTRACKED`/`STASHES` + bottom commit box; History: current-branch / `All branches` scope pill + filter input + compact 2-line commit rows with ref badges, short SHAs, authors, ages; Search: `All workspaces` toggle + `Aa`/`ab`/`.*` flags + `Replace` + file-grouped matches).
  - File Tree / Changes / Search list: `24px` rows with `14px` Material file-type icons, chevron disclosure arrows, and right-aligned single-letter git badges (`M`, `U`, `?`, `A`, `D`) in semantic git colors.
  - Bottom **Agent & App Context Footer** (`No active apps` or `• :3000 by agent · N tasks` + clickable `N waiting` pill).
- **Activity Scope drawer (when Agent Activity rail mode is active):**
  - `36px` header (`ACTIVITY SCOPE` uppercase tracked label + right-aligned framed tabular `{N} waiting` pill in `attention` when waiting > 0).
  - Compact single-line `All Workspaces` selector row (`layers` icon + tabular summary; `raised` + `accent` border when unfiltered).
  - Workspaces partitioned into up to three sections by live status (combining queued agent requests, pending `TaskFinish` views, terminal agents, and listening ports):
    1. **`NEEDS ACTION`** — compact 2-line cards showing workspace icon, truncating name, `{N} waiting` in `attention`, and a contextual subtitle derived from real waiting items (`Claude Code · finish task`, `Antigravity · new task & message`, `Codex · permission`).
    2. **`ACTIVE`** — compact cards for working, finished, or dev-server workspaces with working rings, diff deltas, and live port badges.
    3. **`IDLE WORKSPACES`** — collapsible disclosure header with tabular count and a compact wrapping chip cloud (`RADIUS_SMALL` chips) so idle workspaces never dominate vertical space.
  - Bottom `New Workspace` secondary button.

### 3. Terminal & Command Blocks
- Sits edge-to-edge on `content`.
- **Command Blocks:** Each executed command is a full-width band separated by a `1px hairline` top border.
  - Block header line (`12px` monospace): working directory + git branch on the left (`~/Code/trailhead feature/forecast-cache` in `textTertiary`); status + duration on the right (`✓ · 106ms` in `textTertiary`, or `× 1 · 398ms` in `danger`).
  - Failed blocks receive a subtle `danger`-tinted background wash and a `2px` left `danger` accent bar so failures scan immediately without shouting.
  - Command line starts with `› ` prompt glyph in `textTertiary`, followed by the command and ANSI-colored monospace output (`14px` JetBrains Mono).
- **Terminal Input Bar (docked bottom):**
  - Separated from scrollback by a `1px hairline` on `panel`.
  - Optional top chip row showing divergent context chips (e.g., last command duration pill `✓ 259ms`, divergent cwd/branch only when changed) when needed; collapses cleanly when redundant.
  - Input field (`6px` radius, `chrome` surface, `1px hairlineStrong` border, `accent` border when focused) with leading `›` in `accent`, monospace prompt text (`Run a command…`), and right-aligned `↵ run` hint.

### 4. Code Editor & Breadcrumbs
- Sits on `content`.
- **Breadcrumb bar (`28px`):** Clickable path + enclosing symbol trail (`src > forecast.ts`) with `1px` bottom `hairline` and optional right-aligned action icons (e.g. toggle preview, split).
- **Gutter:** Right-aligned tabular line numbers in `textTertiary` plus `2px` vertical git change bars (`git_added`, `git_modified`, `git_deleted`).
- **Optional right margin guide** (`1px` subtle vertical line at column 120) and thin scrollbars (`20%` text opacity thumb, `35%` on hover).
- **Markdown & Native Mermaid Preview:** Side-by-side split preview with a draggable `20%–80%` divider, GFM tables, runnable fenced shell blocks (`▶ Run`), and native offline Rust **Mermaid** diagrams (`flowchart`, `sequenceDiagram`, `stateDiagram`, `classDiagram`, `erDiagram`, `pie`, `gantt`) rendered as theme-aware SVGs with a `Source` toggle.

### 5. Review (Git Diff) View
- **Top control bar (`36px`, `panel` surface, `1px` bottom hairline):**
  - Left: navigator toggle icon, scope selector dropdown (`Uncommitted changes ⌄`), summary (`5 files +41 -9`).
  - Right: viewed progress (`0/5 viewed`), `Unified | Split` segmented toggle, prev/next hunk icon buttons, prominent `Copy 1 comment` / `Send` button (`accent_soft` fill + `accent` border & text), and refresh/action icons.
- **File Navigator (`220–260px` collapsible left pane):** Filter input (`Filter files (T)`), folder-grouped file rows with viewed checkbox, status letter (`M`, `U`), filename, comment count badge, and `+N -N` counts.
- **Diff Canvas:**
  - Sticky file header (`panel` surface): collapse chevron, status letter, file path, `+11 -3`, `Viewed` checkbox, `Open` link/button.
  - Hunk header row (`panel` tint): monospace `@@ -1,6 +1,8 @@` + right-aligned `Comment` action.
  - Added lines (`success` subtle background wash + `+` gutter) and removed lines (`danger` subtle background wash + `-` gutter) with word-level emphasis and tree-sitter syntax highlighting.
  - **Inline Review Comment card:** Full-width inset block on `overlay`/`panel` with `1px hairlineStrong` border, line reference header (`line 5`), `Edit` / `Delete` actions, and clear body text.

### 6. Agent Activity & Inbox View
- **Header bar (`36px`, `panel` tint + `1px` bottom hairline):**
  - Left: `Agent Activity` title (omitted when pinned in a pane; `Agents` in the compact titlebar menu) + inline tabular status summary (`1 needs you · 1 finished · 2 working` in `attention` or `textTertiary`).
  - Right (Full & Pinned views): `Auto-approve rules` pill button (`zap` icon in `success`, opening Settings filtered to agent approval rules), Scope indicator pill (`layers` + `All Workspaces`, or `folder-git-2` + `<workspace>` + `×` clear button when filtered via the left Activity Scope drawer), plus compact hidden-messages, pin, and close icon buttons.
- **Master-Detail Split:**
  - **Left list (Full Action Center mode):**
    - Uppercase tracked section headers (`NEEDS YOUR ACTION`, repository names, `MESSAGES`) paired with framed tabular count pills (and subtle helper copy on `NEEDS YOUR ACTION` / `Clear` on `MESSAGES`).
    - **Actionable cards (`RADIUS_LARGE` / `8px` on `panel`):** Header line with semantic icon, bold headline, inline kind badge pill (`New Task`, `Finish Task`, `Send Message`, `Archive Task`, `Workspace`, `Permission`, `Needs Input`, `Held Message`), and right-aligned monospace age (`Just now` under 60s); metadata subtitle line; inset preview box on `content` for `Send Message` (or clamped summary text for other requests/finishes); and a bordered card footer bar with a left ghost inspection action and right outline secondary + primary/raised action cluster.
    - **Active / Completed Agent & App Runner cards (`RADIUS` / `6px` on `panel`, `raised` + `accent` tint border when selected):** Left status glyph/ring/green dot, middle 2-line headline/badges/metadata, right monospace age/uptime + visible compact action buttons (`Review Turn`, `Finish`, `Go to Terminal`, `Open App`).
    - **Compact Agents Menu mode (`Mode::Menu`):** Preserves dense dropdown rows and compact heights with footer links (`Open Agent Activity` and `Agent hooks…`).
  - **Right inspector (`panel`/`content` separated by `1px hairline`):** Agent + workspace heading, status subtitle in `attention` (`Waits for your answer`), action button row (`Answer` primary button, `Review Turn` and `Message...` secondary buttons), and clean label-value metadata blocks (`Question`, `Changed this turn`, `Workspace` → Branch / Folder / Turns).

### 7. Command Palette
- Floating modal (`~620px` wide) centered near the top of the viewport on `overlay` surface, `8px` radius, `1px solid hairlineStrong`, `shadow_lg`.
- **Search header:** Mode icon + large monospace/UI input (`>split`, `b:`, `w:`, `h:`, `:`, `%`, `theme:`).
- **Result list:** Dense `34px` rows (`6px` radius when selected). Selected row uses `selection_strong` background. Fuzzy-matched characters highlight in bold `accent`. Category name trails in `textTertiary`; keyboard shortcut sits right-aligned in a `4px` keycap badge.
- **Footer bar (`30px`, `1px` top hairline):** Keycap hints (`↑↓ navigate`, `↵ run`, `esc close`) on the left, mode prefix legend (`> commands  : line  % text  b: branches  w: workspaces  h: history...`) on the right.

### 8. Settings & Keyboard Shortcuts
- **Left navigation (`200px`, `panel` surface):** `Search settings` input (`accent` focus ring) at top, vertical list of categories with `14px` Lucide icons and right-aligned modified-count badges (`3`, `1`), plus bottom `Only changed settings` checkbox and `Open settings.json` link in `accent`.
- **Right settings list (`content` surface):** Centered max-width column (`~720px`), `18px` category heading, `11px` uppercase tracked section headers, horizontal `1px hairline` dividers between setting rows. Each row shows setting title (`13px` medium), monospace key (`font_family` in `textTertiary`), optional description, and right-aligned native control (pill toggle switch in `accent`, dropdown select on `raised`, numeric input + up/down stepper). Modified settings display a `2px` vertical `accent` bar on the left and a subtle reset-arrow button on the right.
- **Appearance Studio (`Settings ▸ Appearance`):** Features `Open Themes Folder` and `Reload Themes` buttons, `Appearance Mode` segmented toggle (`Manual | Follow System`), `Dark Theme` / `Light Theme` slot cards in system mode, a live **Specimen Preview Card** (active theme badge + semantic dots + Rust syntax block + ANSI git-status footer with 16 swatches), filter bar (`All | Dark | Light | Custom` + `Filter themes…` + `39 themes`), and a wrapping swatch-pill grid of all built-in and custom `.toml` themes.
- **Disabled primary buttons & New Task / Finish sheets:** Disabled primary buttons use a muted `raised` fill with `textTertiary` foreground and `1px hairline` border (never low-opacity `accent`) to stay legible on dark themes. Modal sheets like **New Task** align form fields on a consistent `28px` column with a hairline-framed `Branch / Folder / Copies` preview card and `28px` footer buttons.

### 9. Unified Bottom Bar (`32px`)
- Full-width footer on `chrome` with `1px` top `hairline`, `12px` text (`textSecondary`), tabular numerals, and `|` dividers (`hairlineStrong`). Replaces the former stacked per-pane agent toolbelt and deduplicates git branch/diff (which live in the titlebar).
- **Agent Terminal state:**
  - Left: Agent indicator (`working_ring`, `attention` dot, `success` dot, or muted dot) + agent display name + live status (`Working · 4m`, `Needs your input`, `Finished 2m ago`, `Waiting on N subagents · 40s`, `Idle`) + optional truncated status message `|` clickable cwd (copies full path) `|` monospace shell (`›_ fish`).
  - Right (`24px` framed buttons): optional `Message waiting · Insert`, optional `Subagents` dropdown, `Compose` (`raised` + `accent` icon + shortcut hint), `Review Turn` (`panel`), and `Turns` dropdown (`panel`).
- **Regular Terminal state:**
  - Left: Shell live status dot (`success` when ready, `working_ring` when running) + shell name + `· ready` / `· running` `|` clickable cwd with subtle copy icon.
  - Right (`24px` framed buttons): `Split` (`panel`), `History` (`panel`), and `Start Agent` dropdown (`raised` + `accent` `bot` icon).
- **Editor / Review / History / Agent Activity states:** Preserves global alerts (`Restricted`, `Problems`, listening ports, `Update`, transient notices) plus contextual cursor (`Ln 1, Col 1`), Vim mode, indentation, EOL, `UTF-8`, LSP progress, language, preview, staged/unstaged counts, and Agent Activity summary.

---

## Do's and Don'ts

### Do
- **Do** keep the `40px` titlebar, `40px` Activity Rail + `272px` default drawer, and `32px` unified bottom bar proportions consistent across every full-window screen so new features feel native to Impulse.
- **Do** use `1px solid hairline` dividers and subtle surface steps (`chrome` → `panel` → `content`) to organize dense information cleanly.
- **Do** preserve WCAG AA contrast (`>= 4.5:1`) for all primary text, semantic badges, and buttons in both dark (`Nord` / `Harbor Dark`) and light (`Harbor`) themes.
- **Do** use `Inter` (`12–13px`) for UI chrome and `JetBrains Mono` (`12–14px`) for code, commands, paths, branches, ports, diffs, and setting keys.
- **Do** reserve color for semantic meaning (`accent` focus/primary, `success` additions/pass, `danger` deletions/fail, `working` purple, `attention` amber/orange) and keep at most one primary solid `accent` button per panel/dialog context.
- **Do** show explicit keyboard shortcuts inside subtle `4px` keycaps where actions are keyboard-driven.

### Don't
- **Don't** turn panels or sections into floating rounded web-app cards with heavy drop shadows or generous `24–32px` outer margins.
- **Don't** use gradients, glassmorphism, neon glows, or decorative illustrations inside the IDE workbench.
- **Don't** invent extra chrome bars or stacked double-headers when an action belongs in the existing titlebar, pane header, review sub-header, or command palette.
- **Don't** mix conflicting accent hues on the same screen or place light white text on low-contrast light accents (e.g., Nord's `#88c0d0` accent always takes dark `#14141a` foreground text, never white).
- **Don't** use vague placeholder text or marketing copy—always render realistic developer context (file paths, git branches, diff counts, shell commands, agent tool calls).
