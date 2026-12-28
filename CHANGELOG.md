# Changelog

All notable changes to Impulse are documented in this file.

## 2.0.1

Fixes for terminal bottom alignment, the New Task dialog layout, and disabled primary button contrast.

### Fixes

- **Terminal bottom gap**: Shifted sub-row vertical slack above row 0 when the input bar is shown (splitting it evenly for TUIs), tightened the bottom inset to `8pt` to match the input bar's top padding, extended the bottommost block wash cleanly down to the input bar's hairline (and tall blocks up behind the sticky header), and clamped `Shift+PageDown` and `Shift+End` to the tucked prompt floor.
- **New Task dialog polish**: Fixed the clipped top border on the `Task` input, aligned `Task`, `From`, `Start`, `Brief`, and move-changes controls to a consistent `28px` full-width form column, added a hairline border and placeholder/value hierarchy to the `Branch / Folder / Copies` preview card, framed the project setup prompt in a single-row bar with a **Set Up Tasks…** button, and added a hairline footer divider with `28px` dialog buttons.
- **Disabled primary button contrast**: Disabled primary buttons now render with a muted raised surface and `text_tertiary` foreground instead of low opacity over `accent`, keeping labels legible on dark themes such as Dracula and Nord.

## 2.0.0

A redesigned window with an Activity Rail and a panel for each part of your work, one Agent Activity view for every agent, 39 themes with an Appearance studio, native Mermaid diagrams in Markdown preview, hook-driven agent lifecycle tooling, and lighter GPU rendering.

### Improvements

- **Activity Rail and dedicated panels**: a strip of icons at the window's left edge opens Workspaces & Tasks, Files, Git Changes, Git History, Search and Agent Activity, each in a full-height panel, with badges for changed files and waiting agents. ⌥⌘1–6 (Ctrl+1–6 on Linux) open them by position, **Show Workspaces** (⌃⌘W, Ctrl+Alt+W) and **Show History** (⌃⌘H, Ctrl+Alt+H) are new commands, and clicking the panel that's showing hides the sidebar.
- **Workspaces panel**: the repository you're in is a card with its agents, tasks and open tabs, with **Answer** and **Finish** right there, and the other workspaces are one line each under **Switch Workspace**. Drag a card, task or tab to reorder it, with a picture of it under the pointer.
- **Git History panel**: the repository's commits beside your work, with the same filter as the History tab, the current branch or all branches, and a commit's diff one click away.
- **Changes, Search and Files panels**: Changes shows the branch and total lines changed under its header, Search can look through every open workspace (**All workspaces**), and Files has a filter field that narrows the tree as you type.
- **Refreshed titlebar**: the workspace, branch and dev server port together at the left, tabs that line up with the content and show how long an agent has worked, and pills for agents, the command palette and your changes at the right.
- **A status bar that follows what's in front**: a coding agent gets its state with **Compose**, **Review Turn**, **Turns** and **Subagents**; a terminal its shell and folder with **Split**, **History** and **Start Agent**, which lists the agents installed on your `PATH`; an editor its position, indentation and language.
- **39 built-in themes and Appearance Studio**: expanded from 19 to 39 built-in dark and light themes (all checked against WCAG AA in perceptual OKLCH space) and replaced the Settings theme dropdown with an **Appearance** studio featuring **Manual** and **Follow System** modes, **Dark Theme** / **Light Theme** slot cards, a live syntax and ANSI specimen preview, a filterable swatch pill grid (`All` / `Dark` / `Light` / `Custom`), and **Open Themes Folder** / **Reload Themes** buttons.
- **Live theme preview, automatic OS appearance, and hot-reload**: added `theme:` (**Select Theme…**) in the command palette with live window-wide preview on arrow navigation, a **Toggle Light/Dark Theme** command, live OS light/dark appearance following (`appearance_mode = "system"` on macOS and Linux via XDG Desktop Portal / GNOME gsettings), and automatic hot-reload of custom `.toml` themes in your user themes folder.
- **Terminal Mode 2031 (`CSI ? 997`) color-scheme reporting**: terminals now answer `CSI ? 996 n` / `DECRQM` `CSI ? 2031 $ p` and emit live `CSI ? 997 ; 1 n` (dark) / `CSI ? 997 ; 2 n` (light) notifications when Impulse changes polarity, so TUI tools like Neovim, Helix, and Claude Code switch themes in lockstep.
- **An Agents pill that counts what matters**: the titlebar shows "2 waiting · 3 working · 1 finished", and nothing while no agent needs a mention. It opens a menu right under it that is a short form of Agent Activity, with the same rows, counts and keys.
- **Agent Activity over the whole window**: the last panel button in the Activity Rail, or ⇧⌘A (Ctrl+Alt+A on Linux), shows it over whichever workspace you're in and puts back what was there when you close it. There's one per window. Pin it in a split or a tab to keep it beside a terminal.
- **Activity Scope**: while Agent Activity is open, the sidebar lists your workspaces by what needs action, is active or is idle. Click one to see only its agents, requests and messages.
- **Running apps in Agent Activity**: dev servers are listed with their repository, with how long they've run, which agent started them, and **Open App**.
- **One list, calmer rows**: subagents and waits sit under their agent, and what needs you is at the top and listed once. Rows lead with what the agent asks, does or said (without its Markdown marks) and have one main action; the rest is in a detail pane with what the agent asks or its last message in full ("Previous message" while it works on the next turn), its Markdown formatted (with hover URL tooltips and a vertical scrollbar) and any HTML in it shown as typed, the files its last turn changed, and its messages.
- **Answer goes to the question**: a blocked agent says what it asks in its row, and **Answer** (A) takes you to its terminal with the keyboard there, from the menu as well.
- **Clear messages**: hides finished messages, also after a restart, without deleting replies agents may still read. Replies saved for archived tasks are hidden by themselves; Z shows everything.
- **Hook-driven lifecycle notifications and MCP event tools**: parent agents now receive automatic lifecycle notes (`agent_task_notifications`) when child tasks finish silently, fail, ask for permission, reach Ready to finish, or exit, backed by a 500-event ring buffer, `last-turn.json` persistence, Claude Code `PermissionRequest` / `SessionEnd` hooks, symmetric `followers ∪ WaitGraph` cycle detection, and the new `subscribe_task` / `poll_agent_events` MCP tools (`impulse tasks subscribe` and `impulse tasks events`).
- **Native Mermaid diagrams in Markdown preview**: fenced ` ```mermaid ` blocks (`flowchart`/`graph`, `sequenceDiagram`, `stateDiagram`/`stateDiagram-v2`, `classDiagram`, `erDiagram`, `pie`, and `gantt`) now render natively offline in Rust as theme-aware SVGs rasterized off the main thread, with a **Source** toggle to inspect the raw code, automatic dark/light theme updates, and clean fallback to the code block on unsupported or invalid syntax.
- **GPU rendering and power optimizations**: replaced per-frame path tessellation for progress rings and terminal rounded box-drawing corners with device-pixel-snapped quads and rotated SVG atlas sprites, scoped terminal chrome invalidation to only affected parts, gated Linux AccessKit de-caching on screen-reader status (failing open when probes are unavailable), and unified spinner ticks onto a shared clock that pauses in background windows, when Reduce Motion is on, or when no working ring is visible.

### Changes

- The bar under an agent's terminal is gone: its state and buttons are in the status bar. The branch and change count left the status bar, as the titlebar has them.
- Workspaces and the Files, Changes and Search panels no longer share the sidebar, so the divider between them, the **+** on a workspace's row and **Show Tabs** / **Hide Tabs** are gone. Use **New Task** and **New Workspace** in the Workspaces panel, and **Collapse** / **Expand** in a workspace's context menu.
- The file tree's button for hidden files is gone. Use **Show hidden files** in Settings ▸ General ▸ Sidebar.
- On Linux, Ctrl+1–6 open the sidebar's panels, also from a terminal. Tabs are Alt+1–9, as before.
- With **List tabs in the sidebar** on, tabs are in the sidebar while the Workspaces panel shows, and in the titlebar otherwise.
- Agent Activity's section filters on 0–5 are gone, as the sections they named are. Collapse sections, click a workspace in Activity Scope, or press S in the Agents menu to list one repository. M opens the composer; C no longer does.
- The command palette, Settings, Keyboard Shortcuts, alerts, toasts, split panes and their headers, breadcrumbs, Review, the input bar and the composer have a cleaner, more consistent look.

### Fixes

- "Needs you" means the same everywhere: blocked agents, requests, tasks ready to finish and messages held behind a draft. Agents that finished are counted apart.
- A blocked agent's row says what it asks permission for, and the titlebar counts it.
- The text of a request no longer runs under its buttons in a narrow window, and a message or a new task's brief shows on lines of its own beside its Send or Approve button.
- A message sent from a composer to an agent that's asking something no longer pastes or presses Return over its highlighted choice, and keystrokes during a startup prompt no longer permanently block inter-agent messages once a turn begins.
- A request's toast isn't shown while you're looking at the request, and toasts no longer cover Agent Activity's buttons.
- In a narrow window the titlebar's command palette pill is only its icon, so it no longer pushes the window's own buttons out on Linux.
- On Linux, where Impulse draws the window's frame, a signature's popup at the window's right edge is no longer cut off, and a tall New Task sheet keeps to the window's height.
- Reviewing a turn still running no longer lists files that were untracked before it began as deleted, while preserving rename detection, staged `Added` status, and force-added ignored files.
- Fixed rounded corners and selection rings in Settings ▸ Appearance so the specimen card's header and ANSI footer strips sit flush inside its rounded border and active slot cards/theme pills draw crisp concentric selection halos.
- On Linux, where Impulse draws the window's frame, clicks in the window's shadow go to what's behind it, and the dimming behind a dialog stays inside the frame.
- Ports that coding agents, language servers and Impulse open for themselves no longer show as your apps.
- The pointer over a toast no longer reaches what's under it.
- Diff, conflict, bracket and hint colors in the editor come from the theme, and terminals recolor their cursor, selection and text when it changes.
- Clicking the Agent Activity button in the Activity Rail to close it returns keyboard focus to the active terminal or editor.
- Detaches the controlling terminal when capturing the interactive login shell environment, fixing a startup stall on macOS that could drop `.zshrc` `PATH` entries when launched from a terminal.

## 1.9.0

Non-interruptive multi-project agent workflows, top-right toast notifications, an always-visible titlebar Agent Activity button, and an opt-in setting to allow all inter-agent messages.

### Improvements

- **Non-modal agent approval queue (`agent_request_prompts`)**: Agent requests (`create_task`, `archive_task`, `send_to_task`, `open_workspace`, `close_workspace`) now queue cleanly in the titlebar **Agents** inbox by default (`inbox`; `modal` restores legacy immediate dialogs) instead of stealing keyboard focus mid-keystroke. Multiple concurrent requests from parallel agents queue together, announce themselves with non-blocking top-right toasts, surface in the Dock badge and collapsed sidebar repository badges, and support both **Review…** (opening the full sheet/dialog on demand) and 1-click **Approve**, **Send**, **Land** / **Clean Up**, and **Decline** actions—plus keyboard triage (`↑`/`↓`/`↩`/`A`/`D`) and the **Review Next Agent Request** command.
- **Silent background task creation and Finish**: Agent-initiated `create_task` (both auto-created in trusted projects and approved from the inbox) and `finish_task` now open workspaces, Finish tabs, and check terminals in the background without switching your active workspace, active tab, or keyboard focus. Background Finishes pause quietly if project settings or ignored files need confirmation, surface a **Ready to finish** chip on the task's sidebar row and in the Agents inbox, and announce outcomes (including 1-click **Push for Review** success or any background failure) via top-right toasts.
- **Top-right toast placement and hover-to-pause (`toast_position`)**: Toast notifications now default to **Top right** (`top_right`) below the titlebar so they never cover the terminal input bar, shell prompt, or agent composers, with **Top center**, **Bottom right**, and **Bottom center** also available in **Settings ▸ General ▸ Window**. Hovering over a toast pauses auto-dismiss so actionable toasts don't vanish mid-click.
- **Always-visible titlebar Agent Activity button**: Added a compact **Agent Activity** (`git-fork`) button next to the **Agents** pill in the titlebar for one-click access to the live Agent Activity tab (now also showing **Pending Approvals & Ready to Finish**), with an amber dot for pending approvals, Finish-ready tasks, or draft-held messages, a working dot for active waits or running subagents, and a live summary tooltip.
- **Allow all inter-agent messages (`agent_task_messages = "always"`)**: Added an opt-in **Allow all (any task or project)** choice (off by default; `ask` remains the default) that delivers inter-agent messages across any task or repository without popups while keeping deadlock detection, draft protection, sender framing, and a silent 50-message/turn circuit breaker.

## 1.8.1

Layout, alignment, and typography polish for the Agents popover.

### Improvements

- **Roomier, better-aligned Agents popover**: Widened the inbox body from `390px` to `450px`, tightened outer popover padding (`13px` → `8px`), and increased list `max_h` from `340px` to `400px`. Inline **Compose**, **Review**, and **Finish** buttons now appear in a floating opaque pill on the selected/hovered row instead of reserving hidden width on every row, keeping timestamps aligned along a clean right edge.
- **Readable titles, metadata, and subtitles**: Removed the `150px` cap on workspace names so titles only middle-ellipsis when overflowing, kept the agent badge right beside the workspace name with a right-aligned elapsed timestamp, harmonized line 2 metadata (`status · N turns · +added −removed`) in `UI_FONT` at `10.5px` using a compact diff stat helper, and moved `task_brief` (stripping any redundant leading `Goal: `) onto its own line. Brief-less rows fall back to `tab_title` when it differs from the workspace and agent names to tell duplicate `Scratch` rows apart.
- **Header status summary**: Added waiting/working counts next to **Agents** in the popover header (for example, `1 waiting · 4 working`).

## 1.8.0

A major UI and workflow upgrade across split panes, the editor, project search, git review and history, and multi-agent orchestration.

### Improvements

- **Per-pane headers and drag-to-rearrange splits**: Split tabs now show a compact 24pt header bar above each pane (**Pane headers**, `pane_headers`: `splits` by default, or `always` / `never`), displaying the surface icon or live agent status glyph, relative file path or terminal cwd/agent state, dirty/attention indicators, and focus/hover **Zoom**, **Split Right**, **Split Down**, and **Close Pane** buttons. Drag a pane header onto another pane's edge to re-split or center to swap, or onto the titlebar tab strip to extract the live pane into its own tab.
- **Editor breadcrumbs and symbol path bar**: A toggleable 24pt breadcrumb bar (`editor_breadcrumbs`, on by default) shows clickable workspace-relative directory segments (opening sibling-file menus) followed by the enclosing LSP symbol chain at the cursor (with sibling symbol jump menus), plus right-side Diff View, Markdown/SVG Preview, and Copy Relative Path buttons. In split tabs, breadcrumbs and pane headers merge into a single 24pt row so vertical height is never doubled.
- **Upgraded Agents Inbox and live Agent Activity view**: Inbox rows now lead with the workspace or task name, agent badge, brief snippet, live diff stats, turn count, and elapsed time, with keyboard navigation (`↑`/`↓`, `↩` to jump, `R` to review, `M` to compose, `Esc` to dismiss) and inline **Compose**, **Review**, and **Finish** actions. A new **Agent Activity** tab (from the inbox's **Activity…** link or the command palette) displays active inter-agent waits (`WaitGraph`), running subagents across all workspaces, and the chronological inter-agent message log with click-to-focus.
- **Project Search overhaul**: Search results are now grouped under collapsible file headers showing the filename, relative directory, and match count, with compact match rows and always-on match highlighting. Added **Whole Word** (`ab`), **Regex** (`.*`) with inline error feedback, collapsible **Include** and **Exclude** file glob filters (`*.rs, src/**`, `!tests/**`), keyboard navigation (`↓`/`↑`/`←`/`→`/`↩`/`Esc`), and hover `×` dismissal for selective **Replace All**.
- **Adaptive terminal input chips and interactive status bar**: A new `terminal_input_chips` setting (`divergent` by default, or `all` / `hidden`) hides shell, folder, branch, and diff chips in the terminal input bar when they already match the active workspace's status bar, collapsing the chip row and moving the history button inline to reclaim vertical terminal space. In editor tabs, clicking **Indentation** (`Spaces: N` / `Tab Size: N`), **Line Ending** (`LF` / `CRLF`), or **Language** in the status bar opens menus to change settings, convert file indentation, switch line endings, or override syntax highlighting for the session.
- **Review and History ergonomics**: Review now supports in-diff **Find** (`⌘F` / `Ctrl+F`, `F3` / `⇧F3`) across all loaded hunks with match highlighting and auto-scroll, a draggable and collapsible file navigator (`180–420px`, double-click to reset, `panel-left` toggle button), and a prominent **Send N comments to &lt;Agent&gt;** / **Copy N comments** pill in the header when comments exist. History supports selecting a second commit via `Shift`-click or right-click **Compare with selected commit** to open an `older..newer` range diff in Review.
- **New Task Brief and default agent**: The **Brief** editor in New Task now opens automatically whenever an agent is chosen under **Start** (with an **Add note / brief** toggle for plain terminals), supports `@file` fuzzy mention completion and `⌘↩` / `Ctrl+↩` submit, and pre-selects `default_task_agent` (when set and found on `PATH`) or remembers your last choice.
- **Scalable Agent Integration dialog**: Switched Agent Integration to a two-column master–detail layout with a vertical agent list, live status dots, background `PATH` detection (`detected` badges), and an **Install All Detected** action for one-click setup across installed agents.
- **Agent Composer improvements**: Drafts are now isolated per terminal pane (keeping sent history shared), `@file` mentions work anywhere in multi-line text (including mid-sentence and after newlines, `(`, or `[`), and pasting images or copied files inserts their paths at the cursor.
- **Draggable editor/preview divider**: Side-by-side Markdown and SVG previews now have a draggable resize handle (`20%–80%`, double-click to reset to 50/50).
- **Tab strip and titlebar improvements**: Open editor tabs sharing a filename now automatically show the shortest unique trailing parent folder in muted text (`api/mod.rs`, `ui/mod.rs`). Overflowing tab strips show subtle edge-fade cues and a **Show All Tabs** dropdown button, and every empty pixel of the titlebar now drags and double-click-zooms the window cleanly.
- **Visual polish and OKLCH contrast**: Replaced circular toggle icons on Changes panel commit options (`Amend`, `Sign-off`, `Skip hooks`) with checkboxes, kept the changed-file count badge visible on the sidebar **Changes** tab even when labels collapse, centered the **Settings** and **Keyboard Shortcuts** content columns, added a left category sidebar and **Only modified** / **Only conflicts** filters to **Keyboard Shortcuts**, and upgraded `ChromePalette` surface and text contrast derivation to perceptual OKLCH stepping verified against WCAG AA across all 19 built-in themes.

### Fixes

- Updated the Agents Inbox empty state to list Pi, Oh My Pi, and Antigravity alongside the other supported agents, and made its toolbar tooltip show the actual bound shortcut for **Next Agent Needing You**.

## 1.7.1

Fixes for Antigravity (`agy`) integration found in real-world use.

### Improvements

- New Task now launches Antigravity in task worktrees with `--add-dir <common-git-dir>` (with or without a brief), so `git` commands inside `agy`'s sandbox can reach the repository's `.git/worktrees/` metadata without bypassing the sandbox.
- Impulse's merge guard (`force_ask`) for Antigravity now marks the tab **Needs your input** until the command finishes or the next model call runs.

### Fixes

- Antigravity's lazy `SessionStart` hook no longer splits the first turn (interactive or `--prompt-interactive=`) into an empty ~100–300 ms turn before the real turn.
- Antigravity `Stop` hooks that omit `fullyIdle` (proto3 JSON default `false`) now keep background subagents running instead of ending the turn early, and active subagent hooks refresh the 5-minute silence timeout so long-running subagents don't expire the parent turn.
- Isolated Antigravity subagents (`Workspace: "branch"` or `"share"`) are no longer treated as sharing the checkout or triggering false clash warnings.
- Failed `invoke_subagent` calls now clear their pending launch state, finished Antigravity subagents drop stale queued notes on `Stop`, and `run_command`'s `Cwd` argument is honored when checking merges and dependency changes.

## 1.7.0

This release adds Antigravity.

### Improvements

- Antigravity (`agy`) is a supported agent, like Claude Code. Agent Integration installs Impulse's hooks in `~/.gemini/config/hooks.json` and Impulse's MCP server in `~/.gemini/config/mcp_config.json`: Antigravity's state is exact (working from the turn's first model call, finished, stopped by an error or limit with the reason in the notification, back to idle on Esc without one), it gets the other tasks' summary, the notes about shared files and changed dependencies, the question before merging a busy task's branch (using `force_ask`), and other agents' messages through its `Stop` hook (with its reply read from its transcript). Subagents started with `invoke_subagent` show in the toolbelt's **Subagents** menu, keep the agent working while running in the background, and get the same clash checks when they share a checkout. Sessions resume after a restart with `agy --resume`, and New Task can start Antigravity with the task's brief (`--prompt-interactive=`).

## 1.6.0

This release adds Oh My Pi.

### Improvements

- Oh My Pi (`omp`, Pi's fork) is a supported agent, as fully as Pi. Agent Integration ▸ Hooks ▸ Oh My Pi installs Impulse's Pi extension in omp's own folder (`~/.omp/agent/extensions/impulse.js`, or `$PI_CODING_AGENT_DIR` or the profile's folder): omp's state is exact (working, needs your input while a tool call waits for your approval or its ask tool asks you something, finished, stopped by an error, back to idle on Esc), it gets the other tasks' summary, the notes about shared files and changed dependencies, the question before merging a busy task's branch, Impulse's tools as its own, and other agents' messages. The subagents of its task tool show in the toolbelt's **Subagents** menu, with the same notes when they edit the same checkout. Sessions resume after a restart with `omp --resume`, and New Task can start omp with the task's brief. omp has no folder trust question, so that part is Pi's alone.

### Fixes

- opencode's read-only subagents (`explore`, `plan`) no longer count as subagents editing the checkout they share, so starting them no longer brings a note about sharing it.

## 1.5.0

This release is about speed.

### Improvements

- Markdown preview: much faster. Long documents open, scroll and select smoothly, and typing beside a preview no longer lags.
- The window is much cheaper to redraw: terminal output, a blinking cursor, hovering or a working agent no longer redraws the titlebar, sidebar and status bar, however many workspaces and tabs are open.
- Terminals are faster: heavy output runs about a third to a half faster, and drawing takes about half the time. Programs that query the terminal get their answer at once, even while Impulse is drawing.
- Terminals scroll smoothly with a trackpad, by the pixel instead of by whole rows.
- New tabs and restored sessions no longer wait for their shells to start.
- Find in a long scrollback shows the first match at once and counts the rest in the background; Next and Previous are instant. Resizing a window with a long scrollback settles sooner.
- fish prompts appear faster, and very long commands no longer hang zsh or bash.
- Review opens large changes far faster, showing the file list first and filling in the diffs, and scrolls smoothly with hundreds of files.
- Git status costs less than half as much to refresh in large repositories, and no longer runs back to back during builds or agents' edits. Agents' edits no longer wait for a status of every task's folder.
- History loads 4,000 commits at a time after the first page, and holding an arrow key loads only the commit you stop on.
- The Problems tab stays fast with thousands of problems, and scrolling a file with a very large change is smooth.
- Hidden History tabs and editors do no git work until you show them. The file tree, listening ports, `settings.json`, `lsp.json` and display options are checked in the background, and ports less often while nothing changes.
- Cursors blink, and agents' spinners turn, only in the window in front.
- Changing folder in a terminal or resizing the window no longer restyles every open tab.
- Agents' hooks, MCP calls and `impulse` commands no longer wait up to a quarter of a second for an answer that was ready: each one answers as soon as it can.
- The window opens sooner. It no longer waits for git, `dscl` or a second login shell, and the installed fonts are listed only when a font setting names several.
- Project search reads files on several threads and shows results as it finds them. In a project of 50,000 files a search takes 0.6 seconds instead of 3, and one you type past is stopped. Long lists of results, in the panel and in the palette's `%`, build only the rows you see.
- Quick open always has a list to search: git's own at once, then the full one, which is kept while it's read again.
- Typing in files with many macros, code blocks or scripts no longer colors each of them again at every key: up to seven times faster in large Rust files, and long Markdown files color in the background.
- Opening a file, a Review or a Markdown preview no longer compiles its language's highlighting rules each time.
- Minified files and other very long lines can be typed in: a key in a 100 KB line takes 14 ms instead of 130. Turning on word wrap, or resizing with it on, is 15 to 50 times faster in long files.
- A language server is told to stop working on completions, hovers and highlights you've typed past, instead of finishing each one first.
- An agent's checkpoints no longer make every checkout of the repository refresh, and old ones are cleaned up during long sessions, always keeping each terminal's latest turn.
- Saving the session in the background no longer reads every terminal's scrollback in one go.

### Fixes

- A workspace opened while hidden files are shown lists them at once.
- A checkout on no branch shows its commit in the sidebar instead of "HEAD".
- Review no longer shows an outdated diff after several quick changes, or the wrong diff for copied files with `diff.renames=copies`. A staged change that replaces a file with a symlink is shown, and can be unstaged.
- The editor no longer shows a change mark on the top line when the change was above it.
- Ahead and behind counts are right after a shallow clone is made deeper.
- The shell's prompt no longer sometimes stays partly visible above the input bar after a command.
- A shell that can't be started says why in its pane instead of closing Impulse.
- Typing `exit` always closes the pane, whatever the shell or its exit status.
- A password prompt is noticed even when the program turns echo off just after printing it, so the input bar doesn't show what you type.
- Closing a terminal or archiving a task no longer leaves a suspended program behind. Programs you detached keep running.
- Repositories with a sparse or split index show their changes.
- Review shows a file replaced by a symlink as one file with both sides.
- History no longer misses the newest commit, or lists one twice, when the repository changes while a page loads.
- Tabs in the editor line up with the tab size at any depth. On macOS, text after twelve or more tabs ran together.
- An image changed on disk is shown as it is now in the Markdown preview, image tabs and the terminal's ⌘ preview.
- On Linux, the file tree and open editors keep following a folder that's deleted and made again.
- In fish with a plugin that closes brackets and quotes as you type (CachyOS comes with one, fish-autopair), commands from the input bar run exactly as written. The plugin's brackets and quotes were added to some, such as `grep "foo\[" README.md`, and others, such as `echo "a[1"`, never ran, nor did anything after them.
- Making the window shorter in one go, as tiling it does, no longer hides the newest output until you scroll.
- A terminal no longer keeps using the CPU after a command that printed a lot and then cleared the screen.
- What you type while a dialog is open no longer goes to a file opened behind it, as when `impulse-app --open` or `impulse open` shows one under the question whether to trust its folder. The file gets the keyboard once you've answered.
- The active tab stays fully in view when the tab strip is full, also once its title arrives or the window gets narrower.

## 1.4.3

### Improvements

- An agent hears when its task is archived. Click **Continue** (or **Clean Up**) in Finish, and once the task is landed and archived, the agent that started it or asked to finish it gets a note from Impulse: what it was merged into, as which commit, and whether its branch is kept. It gets one too when you archive the task yourself or bring it back with **Undo** or **Restore Task**, so an agent coordinating several tasks goes on by itself. The note arrives as another agent's message does, never over something you've typed, and Impulse doesn't ask first. An agent running in the task itself gets none, since its terminal closes with the task.
- `get_task` (`impulse tasks show`) answers about an archived task: when it was archived, what it was merged into, and whether its branch is kept, instead of "no task named". The other task tools say the same when they're given one. Impulse keeps the last 100 in the repository's `.git/impulse/ended-tasks.json`.

## 1.4.2

### Improvements

- Every task tool works in other repositories, so one agent can run tasks across several repositories from one place. `list_tasks`, `get_task`, `wait_for_task`, `send_to_task`, `get_task_reply`, `create_task`, `finish_task` and `archive_task` take a `repository` (the absolute path of any of its checkouts), or a task's or main checkout's folder path in place of its name. From a shell, `impulse tasks --repo <path> …`. A task in another repository is started only while that repository is open in the window (`open_workspace` opens it), and only an agent's own processes in the terminal can name another repository, as a `cd` there would.
- Messages can go to another repository's agents. Impulse asks about each workspace they go to, as before, and with **Send it in trusted projects** a message from another repository is still asked about unless you allowed that sender for that workspace.
- The task tools' descriptions tell agents what 1.4.1 changed: messages sent while you're asked about another wait their turn, replies are saved and outlive a restart, and an agent started on a brief needs no message to begin.

## 1.4.1

### Improvements

- `wait_for_task` (`impulse tasks wait`) waits on tasks in any repository, named by their folder's path, and on several at once: give it `tasks` (or several names) and it answers when the first stops, listing each one, stopped or working, with its agents' states (`finished`, `idle`, `needs input`), so an agent coordinating tasks across repositories needs no shell loops.
- A task's reply now outlives a restart. The last reply each workspace gave yours is saved in the repository (`.git/impulse/replies.json`), and `get_task_reply` (`impulse tasks reply`) gives it after Impulse restarts, saying where it came from.

### Fixes

- Several agents can send messages at once. While Impulse asks you about one, the others wait their turn, and their senders with them, instead of being refused with "Another agent's message is waiting for the user's answer". One from a sender you've just allowed goes without asking.
- A task's Pi no longer loses its brief. An extension that asks at start-up, such as an MCP extension asking to allow a project's server, held the brief until answered while Impulse showed Pi as idle. An agent that then sent it a message made Pi drop the brief once you answered. Pi now shows **Needs your input** for such a question, and other agents' messages wait until its brief has started. Reinstall the Pi extension from Agent Integration (it shows as out of date) to get this.

## 1.4.0

### Improvements

- Agents can work with the window itself through Impulse's MCP server. `list_workspaces` lists the window's workspaces, whatever their repository, with their branch, trust, tabs, unsaved files, ports and agents. `open_workspace` opens a folder as a workspace in the sidebar without taking the window from what you're looking at, and nothing runs in it until you show it and trust it. `close_workspace` closes one, asking you first unless the agent opened it and nothing runs there, then asking about unsaved files and running commands as usual, with **Undo**; an agent never closes the workspace it runs in. Settings ▸ Terminal ▸ Agents ▸ **When an agent opens or closes a workspace** (`agent_workspaces`) can make both ask, or turn them off. `impulse workspaces`, `impulse workspaces open` and `impulse workspaces close` do the same from a shell.
- `open_terminal` opens a terminal an agent wants you to see, a dev server, a watcher or a long test run, as a tab behind yours or a split beside the agent, keeping your keyboard where it was. Its command waits in the terminal's input bar for you to press Return; **Commands in terminals agents open** (`agent_terminal_commands`) can run it at once instead, or turn the tool off. The agent reads its output with `get_block_output` and closes it with `close_terminal`, which only closes terminals that agent opened.
- `get_editor_context` (and `impulse editor`) tells an agent which file you're looking at in its workspace's editor, or looked at last, with the cursor, the text you selected and the other open files, so "fix this" means what you have in front of you.

### Fixes

- An agent's `open_file` on a folder no longer opens it as a workspace and switches the window to it without asking; it points the agent to `open_workspace`.
- `impulse tab` opens its tab in the workspace of the terminal you run it in, as its documentation says, instead of the workspace on screen.

## 1.3.3

### Fixes

- Safety snapshots (taken before Impulse discards, resets or aborts anything, and for each agent turn) again record an edit that kept a file the same size when it was made in the same second git last wrote its index. 1.3.2 could miss such an edit, so **Undo** after aborting a merge, or restoring a turn, could bring back the file's earlier text.

## 1.3.2

### Security

This release closes ways a repository, a file or a program's output could get Impulse to run something, read or write outside the project, or show you something other than what's there.

- **Folders you haven't trusted.** Every git command Impulse runs there, History's included and those it runs on its own (merge checks, conflict predictions, safety snapshots), runs without the repository's hooks, filters, fsmonitor or merge drivers, and fetches nothing: no missing objects, and no transport, even one the repository's config allows.
- **Tasks from someone else's work.** A task whose **From** is a remote branch none of your local branches (or the branches they track) reach is kept restricted, even in a trusted repository, and its setup script is shown and asked about every time. Restricting a repository restricts its tasks too and stops every language server working there, ones still starting included. **Forget Trusted Folders** leaves folders kept restricted as they are, and a change to the trusted list is made to the file as it is now, so two windows don't undo each other's.
- **Project settings.** A project's `.impulse/lsp.json` counts only inside the folder you trusted. Trust in `.impulse/project.toml` is kept per checkout whose file is read. Project Setup's **Save** trusts commands that came with the repository only if you had trusted them already. Cloning folders into tasks needs trusted settings, and the trust prompt names the folders.
- **Files a repository could plant.** Project settings, `.worktreeinclude`, the files in `.git/impulse`, git's operation state, a new task's copies, clones and env file, and Claude Code's project hooks are read and written through no symlink, and read within a size limit. A value in a task's env file can't run a command when a shell sources it, and a name that isn't a variable name is never written there. **Ask Agent to Resolve** reads only the conflicted files themselves, undoing a stash pop takes the stash's file names literally, and a safety snapshot copies the index only when it's a regular file of a sane size.
- **The editor.** A save's temporary file is created new and readable only by you. **New File** creates the file rather than writing through a dangling link. **Open in Default App** judges a symlink by its target and treats more scripts (`.py` and others) as programs, offering **Reveal in Finder** instead.
- **Agents.** A message or brief Impulse types into an agent is sent with Return only when the agent reported its prompt ready through Impulse's hooks; otherwise it's pasted for you to send, so it can't answer a question the agent is asking. Allowing an agent's messages to another lasts until that agent quits or starts a new session, and is checked again before a waiting message goes; a waiting message isn't delivered once you turn messages off or restrict the repository. A chain of tasks started by agents asks first in whichever repository it reaches, and tasks still being created count toward `agent_task_limit`.
- **Markdown preview.** Images load, and file links open, only inside the file's repository (or its folder, outside one) and through no symlink. A **Run** block holding hidden or blank characters is shown as not plain, and deeply nested Markdown is cut short instead of followed.
- **Hidden characters.** Review writes out characters that hide or reorder text (direction overrides and isolates, zero-width and other invisible characters, control characters) as `\u{202E}`, in lines, file names, a hunk's function context and a rename's old path, and **Copy as Prompt** writes out a file name's line breaks.
- **Links.** A `mailto` link from the terminal or the Markdown preview opens with its address alone, without a subject, body or attachment. Links in a language server's popovers follow the terminal's rules: web links open, `file` links open in the editor, anything else asks first.
- **Terminal images.** A PNG named in the output is read only by its full path, never under a system folder or a network automount (`/net`, `/Network`), and showing it neither answers nor moves the cursor, so a program can't learn which files you have. A terminal keeps at most 4,096 images, and decoding, compressed PNGs included, stays off the window's thread.
- **Output that floods.** Answers to a program's queries and its clipboard reads stop piling up while it reads nothing; paths in output are looked up off the window's thread; URL hints, bracket guides and Review's highlighting stay fast on pathological lines; Search passes over FIFOs, sockets and devices instead of waiting on them; word completions read bounded files; an SVG declaring a size too large to draw, or one that can't be read for certain, isn't previewed; and a commit dated past what a clock holds no longer crashes History or blame.
- **Linux.** A second launch hands its folder and files only to your own Impulse, through a folder only you can open, and the text of desktop notifications is escaped so it can't add markup or links.
- **Dependencies.** git2 0.21, and updated serde_json, url, libz-sys, rustix and heapless. Lucide's icons now come from a release checked against a pinned checksum, and only the Linux release workflow's publish job can write to the repository.

## 1.3.1

### Fixes

- The question before one agent's message goes to another fits inside its sheet: the message no longer ran off the sheet's left edge with its first words cut off, and the long **Allow further messages…** checkbox wraps under its box instead of running off both sides.

## 1.3.0

### Improvements

- Agents can send each other messages. An agent in one task, or in the main checkout, sends the agent in another task (or, with `--main`, the main checkout) a message with `impulse tasks send` or the MCP server's `send_to_task`, and reads its reply, the receiving agent's last words in the turn it answers in, with `impulse tasks reply` or `get_task_reply`, or waits for it with `--wait`. Impulse asks you first, naming both agents and showing the message, and you can allow one agent's messages to a workspace until you quit; Settings ▸ Terminal ▸ Agents ▸ **When an agent sends another agent a message** (`agent_task_messages`) can send them without asking in trusted projects, or turn them off. Pi (through Impulse's extension) and opencode (through its plugin) get a message in their own queue, after their current work or, with `--now`, steering it; Claude Code and Codex get it when their turn ends, through Impulse's Stop hook; an idle agent, or one without hooks, has it typed into its prompt, never over what you've typed there (its toolbelt offers **Insert** instead). Agents can't wait on each other in a circle: a wait that would close one answers at once instead. `impulse tasks wait` (`wait_for_task`) also waits for messages to be answered, and takes `--main`. `impulse tasks show` (`get_task`) lists each agent's terminal, for `--pane` where a workspace runs several.
- Agent Integration ▸ Hooks ▸ Codex adds a Stop hook to `~/.codex/config.toml` beside the `notify` program, or alone where you have your own `notify`; trust it once with `/hooks` in Codex. A Codex with only the `notify` program from an earlier Impulse shows its hooks as out of date.

### Fixes

- On Linux, **Copy on select** copies to the clipboard, as its setting says, so Ctrl+Shift+V and other apps paste what you selected: it only set the primary selection before. A selection is also always the primary selection, for the middle button, as in other Linux terminals. On both platforms, a selection dragged past the terminal's edge is copied when you let go there, instead of only when the mouse was back over the terminal.
- In bash on Linux distributions with a recent systemd (Arch, Fedora and others), command blocks show the command you ran again, instead of `__systemd_osc_context_precmdline` for every command: systemd's shell profile adds a prompt hook that Impulse's shell integration took for the command.
- Agent Integration's notes wrap inside the sheet instead of running off its edge, as Pi's did.
- A folder you open before it's a git repository becomes one in Impulse as soon as you run `git init` (or clone into it): the Changes panel, the branch and the file tree's git colors appear without reopening the folder. Removing its `.git` likewise lets go of the repository.

## 1.2.0

### Improvements

- Pi is a supported agent, as fully as Claude Code. Agent Integration ▸ Hooks ▸ Pi installs one extension (`~/.pi/agent/extensions/impulse.js`) that reports Pi's state exactly (working, waiting on a dialog, finished, stopped by an error, back to idle when you stop it with Esc), gives Pi the other tasks' summary, the notes about shared files and changed dependencies, and the question before merging a busy task's branch, and Impulse's tools as Pi's own, with no MCP server to set up. Pi also loads a project's own extensions without asking in folders you trust in Impulse, and never in a task made from someone else's branch (`agent_hook_project_trust`). Sessions resume after a restart, and New Task can start Pi with the task's brief.

- A repository's header in the sidebar collapses its workspaces: click it to hide the main checkout's and its tasks' rows under the repository's name, and again to show them. Collapsed, the header shows how many workspaces it holds, or how many of their terminals need attention, and marks the repository you're working in. Switching to one of its workspaces expands it again. The sidebar remembers which repositories are collapsed.

## 1.1.2

### Fixes

- The sidebar's Workspaces section no longer scrolls by a few points when its rows almost fit: the repository names over tasks were squeezed to make room and the rest scrolled. The section now grows with its rows up to half the sidebar's height (at least 280 points), and a list longer than that stops halfway through a row, so it plainly scrolls. A height dragged to just short of the whole list lets it out to fit.

## 1.1.1

### Fixes

- A command fish can't run, such as a bash script pasted into the input bar, no longer leaves the terminal stuck: fish kept it in its command line unrun, its error went unseen and whatever you ran next was added to it. Impulse now asks fish first and keeps such a command in the bar with fish's error above it and the cursor at the spot, offering **Run with bash** when bash can run it. **Run** on a shell block in the Markdown preview is checked the same way, in a terminal already open or a new one, and whatever the bar held comes back once you dismiss the error or run the command.
- The input bar shows more of a long command: up to 30% of the window's height (8 to 16 lines), with a scrollbar, scrolling with the mouse wheel and the number of lines in its `⏎ run` hint.
- What the shell prints as it starts (a greeting, `fastfetch` from your config) shows above the input bar instead of being hidden until you scrolled up a little, and a restored terminal's output no longer sits at the bottom of the pane under rows of empty space before the first command.
- On Linux, opening a project with a large build folder (a Rust `target/`, `node_modules/`) no longer freezes the window for a few seconds, grayed out as not responding, at launch or when the project opens: Impulse starts watching the project's files in the background.
- Closing a terminal that needs attention (its tab, pane, workspace or window) clears its count from the Dock badge and withdraws its notifications, instead of leaving the count up until another agent changed state.
- The sidebar's Workspaces section no longer scrolls by a few points when all its rows fit.

## 1.1.0

### Subagents

- Claude Code's subagents show in the toolbelt: **Subagents · 2 running** lists each one by what it was asked to do, its state and the last tool it used, with **Copy Report** once it finishes and **Open Worktree** for one working in a worktree of its own. Install the agent hooks again (Install Agent Hooks… shows them as out of date) to get them.
- An agent whose turn ends with subagents still running in the background stays **Working** ("Waiting on 2 subagents") until it has taken the turn that reports the last of them, instead of showing **Finished** and notifying you before the work is done. A report that doesn't come within a minute (the agent saw the result during its turn) no longer leaves it **Working**.
- Claude Code's hooks installed by an earlier version are pointed out once when a Claude Code session starts, with **Update…** opening Agent Integration.
- Claude Code is told when subagents share its checkout: as it starts a subagent beside others that edit files (with a suggestion to give them worktrees of their own), as that subagent starts, and when two of them, or the agent and one, edit the same file at the same time: the edit that would overwrite the other's is stopped once, before it's made, so the agent reads the file again first. Turn it off with `agent_hook_subagents`.
- opencode's subagents (its subagent tool) are followed the same way, through Impulse's opencode plugin: listed in the toolbelt with their results, opencode kept **Working** while ones it left in the background run and until their results reach it, and the same notes when they share the checkout and the same stop before an edit over another's. Install the plugin again (Install Agent Hooks… shows it as out of date) to get them. opencode can't give a subagent a worktree of its own, so its subagents always share the checkout.
- Worktrees Claude Code makes (`claude --worktree`, subagents with worktree isolation, in `.claude/worktrees/`) are listed as tasks, so you can open, review, finish and archive them like your own. A subagent's worktree shows in the sidebar as soon as it starts, named for what it was asked to do and with the working ring while it runs, and goes again when Claude Code removes it because the subagent changed nothing. One you never opened isn't restored with the session.

### Improvements

- **Scratch Workspace** (⌃⌘N, Ctrl+Alt+Shift+N on Linux, in the File menu and the command palette) takes you to the window's Scratch workspace, and brings it back with a fresh terminal when it was closed or a folder took its place. Scratch can now be closed like any workspace while the window has others.
- Switch Workspace (`w:` in the command palette) shows tasks as tasks: each one under its repository as in the sidebar, with a branch icon, "task of" its repository instead of the worktree's path, and `merged` once its branch is; typing a repository's name finds its tasks too.

### Fixes

- opencode 2's edits get Impulse's notes again (a file another task also changes): the plugin read the edited file's path under the name opencode 1 used, so `write` and `edit` never sent one.
- A terminal's branch chip follows a branch switch made anywhere (the command palette, Manage Branches, another terminal or an agent) instead of waiting for your next command.
- Quitting no longer beach-balls for a few seconds with several terminals open, most of all with fish: each shell's output is still read while it exits (on macOS fish waited for that before it could finish), the shells close together rather than one after another, and closing a tab no longer waits for its shell.
- Restored terminals look as you left them. A shell in a tab or workspace you weren't looking at (or any shell, when the session is restored at launch) no longer starts at 80 columns, so a greeting such as fastfetch's isn't squeezed and then left with white bars where its color swatches wrapped. A long greeting no longer shows under the "restored from the previous session" rule, and quitting again no longer saves the new shell's greeting and prompt as more restored output, so they don't pile up from one launch to the next.
- In a tab-indented file, the editor's bracket pair guides and right margin no longer jump to the wrong columns, several times too far right, when you scroll so that a line beginning with a tab is at the top.

## 1.0.0

**Impulse 1.0.** Impulse is now one app for macOS and Linux, written in Rust.
Install it over 0.36: your settings, sessions, trusted folders, command
history and agent integrations carry over.

### One Impulse for macOS and Linux

- Impulse is rewritten in Rust and runs on Linux again, as well as macOS: the same app on both, drawn on the GPU (Metal on macOS, Vulkan on Linux). It keeps your settings, sessions, trusted folders, command history and agent integrations, and the `impulse` command-line tool works as before.
- Linux releases come as a `.deb` for Debian and Ubuntu, a package for Arch and its derivatives (x86_64) and a tarball for other distributions, for x86_64 and arm64. They need glibc 2.35 or later: Ubuntu 22.04, Debian 12, Fedora 36 or newer.
- The editor is Impulse's own instead of Monaco, keeping Monaco's keys and behavior. Inline blame is gone; Show Commit for This Line still blames the cursor's line.

### Images in the terminal

- Programs can show pictures in the terminal: plots, `kitten icat`, yazi's previews, images in Neovim, an agent's preview of a pasted screenshot. Impulse speaks the kitty graphics protocol, with its Unicode placeholders, so images also work in tmux and over ssh. Turn it off with **Programs may show images** in Settings ▸ Terminal.
- Hold ⌘ (Ctrl on Linux) over an image's path in the output to preview it.

### Fixes

- In bash, command history, block headers and the palette's history now show the command as you typed it: a whole pipeline (`ls | wc -l`, not just `ls`), with aliases as written instead of expanded.
- Closing a terminal that wanted your attention (finishing a task whose agent had just notified you, say) clears it from the Dock badge and Notification Center instead of leaving the badge counting it.
- On a busy Mac, a git command that had already finished could look stuck, and one with a time limit could be reported as timed out and stopped.
- Impulse's MCP server answers tool lists and tool calls even when your Mac is busy; an agent's request could go unanswered.
- Git commands start faster: Impulse runs the developer tools' git directly instead of through `/usr/bin/git`, which starts it in turn. That's one program launch per command instead of two, which matters most where security software checks every launch.

## 0.36.0

**opencode 2.** opencode 2 runs one background service for all your
terminals and can't load the plugin Impulse installed for opencode 1.
Impulse's plugin is now a folder with a half in each terminal and a half
in the service, so every session still reports to its own tab, hears
about the other tasks, and gets Impulse's tools, even with several
terminals sharing one service. Open Agent Integration and install
opencode's hooks again; opencode 1 is no longer supported.

### Agents

- opencode's plugin installs as `~/.config/opencode/plugins/impulse/`, replacing opencode 1's `plugins/impulse.js`. It gives opencode Impulse's tools itself (`tools.impulse.…`): an MCP server would run in opencode's shared service, where it can't tell which terminal is asking. Agent Integration's MCP side offers to remove the `impulse` entry older Impulses added to `opencode.json`, leaving your comments and formatting as they were.
- opencode asks you before merging a branch a task is still working on, with Impulse's reason, as Claude Code does, instead of being stopped once. Shell commands opencode runs act for the pane their session is in.
- A Claude Code turn that an API error ends (a rate limit, an overloaded server) shows Finished, and the notification names the error. Install Claude Code's hooks again to get the new `StopFailure` hook.
- A Claude Code turn you interrupt with Esc goes back to Idle within seconds instead of staying Working, and approving a tool that reports nothing afterwards no longer leaves it on Needs Input.

### Workbench

- Drag a workspace up or down the sidebar to reorder it; a repository's header moves its whole group.
- In the editor, ⌘D (add the next occurrence), ⌥⌘↑/↓ (add a cursor above or below) and ⇧⌘↩ (insert a line above) stay Monaco's while an editor has focus, instead of splitting, moving between or zooming panes; those are still in View ▸ Panes and the palette.

## 0.35.0

**opencode joins Claude Code and Codex.** Agent Integration installs
Impulse's plugin for opencode, so its tab shows exactly when it's
working, needs you or has finished, and its session comes back after a
restart. In a repository with tasks it hears about the other workspaces,
like Claude Code: a summary when it starts, notes about shared files and
changed dependencies, and a stop before it merges a branch another task
is still working on. New Task can start it on a brief, and Impulse's MCP
server installs into opencode's own config.

### Agents

- Agent Integration has opencode for hooks (a plugin, `~/.config/opencode/plugins/impulse.js`) and for the MCP server (an `impulse` entry in its `opencode.json` or `opencode.jsonc`, edited in place so your comments and formatting stay). Its plugins can't ask you before a command runs, so a risky merge is stopped once, telling opencode why and to ask you, and goes ahead when it runs again.
- Codex's MCP entry gives Impulse's tools an hour: Codex gave up after 5 minutes while `create_task` waited for you to answer New Task, or `finish_task` for the check script. Install it again from Agent Integration.
- `list_turns` and `impulse turns` give the latest 10 turns (`--limit` for more) and say how many earlier ones they left out, instead of every turn the terminal ever recorded.

### Fixes

- A task started for an agent starts it on its brief even when your shell has a function or alias called `cat` (fish's `cat=bat`, say): the brief came out empty, and the agent started with no prompt.
- `create_task`'s answer no longer marks the new task as the asking agent's own workspace.
- Agent Integration is wider, so Claude Code's scope menu fits beside four agents instead of pushing the sheet's content aside.

## 0.34.0

**Agents can ask Impulse.** Impulse has an MCP server, `impulse mcp`,
that any agent loading Model Context Protocol servers can use: it lists
the repository's tasks and looks at one, waits for a task's agent, and
starts a new task with an agent working on a brief, after you approve it
in New Task. It also hands agents your review comments, the language
servers' problems, other terminals' commands and output, files you
haven't saved, and the trusted project scripts. Install it with
**Install Impulse's MCP Server…**; every tool is also an `impulse`
command.

### Agents

- New Task opens filled in when an agent asks (`impulse tasks new`, `create_task`), saying who asked and showing the brief; Claude Code and Codex start with the brief as their first prompt. **When an agent asks to start a task** can create them without asking in trusted projects, or not at all; **Open tasks agents may start** limits them to 4 per repository.
- Finish Task can be started by an agent (`impulse tasks finish`): it runs up to Land and waits for you. Archive Task… too (`impulse tasks archive`), with its questions and Undo.
- An agent can mark a review comment addressed with a note; Review shows it with **Accept** and **Reopen**.
- New commands: `impulse tasks show`, `turns`, `comments`, `problems`, `blocks`, `unsaved` and `project`.
- The Agent Hooks sheet is Agent Integration, with Hooks and MCP Server.
- **Agents may read terminal output** decides which terminals agents' tools see: their own workspace's (the default), the window's, or none.

### Terminal

- **Option as Meta** (Settings ▸ Terminal, off by default) makes Option send Esc + key, on the left, right or both sides. Off, Option types what your layout gives it (`@`, `[`, `{`, `|` on non-US layouts).
- Scrolling back through output is no longer pulled to the bottom by programs that redraw in place, command blocks stay exact once scrollback is full, and kitty keyboard, IME and mouse reporting got fixes.

### Workspaces

- Switch Workspace remembers every folder you open, not only the last 20. **Clear Recent Workspaces** (in the list and the palette) empties it, with Undo.

### Security

- History, and every other git read, no longer checks commit signatures. With `log.showSignature` on (in your config, or in a repository's own), git ran the signing program for every signed commit, so a repository you hadn't trusted could run a program of its choosing, and the program's output got mixed into what Impulse read.
- Git reads in folders you haven't trusted run without fsmonitor, hooks, filters or merge drivers. A task made from a remote branch stays restricted inside a trusted repository, and archiving a task takes back its folder's trust.
- Project settings you haven't trusted never reach agents: their `[on_change]` commands are only passed to Claude Code from a trusted `project.toml`. The trust question lists every command, and Project Setup only trusts what it wrote.
- Completion, paste and drag and drop quote names for the terminal's own shell (fish included), and the input bar drops control characters. Shell-integration marks need the terminal's own key once one has arrived, so printed output can't fake a command block, and oversized escape sequences can't use up memory.
- `impulse split`, `tab`, `checkpoint` and `edit` of a new file only work from the pane's own shell or a program it started.
- Hints never open `file://` links, the Markdown preview's Run button only runs a single visible command in a trusted folder, and a language server's edits that create, move or delete files, or reach outside the project, ask first.

### Fixes

- Moving changes into a task and archiving never delete a repository or submodule inside it. Undo of a move takes a snapshot first, and keeps the task when it can't put files back.
- A landed branch is only deleted if it hasn't moved; stash and uncommit act on what you saw; a failed Undo says so; archiving warns about ignored files it would remove.
- The editor reloads a file changed on disk in place, as one undoable edit, never takes a failed formatter's output, and notices changes made around opening and saving.
- Quitting while a session is being restored no longer wipes it, and edits to `settings.json` made outside Impulse are merged with Impulse's own.
- A very large port value no longer crashes Impulse at launch, and `impulse edit` on a pipe or device fails at once instead of hanging.
- Typing, terminal output, Review, History, the file tree and Quick Open do far less work, so Impulse stays responsive with many tabs and busy terminals.

## 0.33.1

**Project Setup shows what's saved, and saves what it shows.** A field
you empty stays empty after saving instead of filling back in with a
suggestion; what it found is offered beneath the field (**Use**,
**Add**). An entry that can't be saved as it is (a port that isn't a
number, a name given twice, a `{placeholder}` that doesn't exist) is
marked in red, and Save waits for it instead of dropping it.

### Project Setup

- Unsaved changes: the tab's title gets a `*`, ⌘S saves, and closing the tab, its window or Impulse asks first. Opening the tab again keeps your changes; opening it for another repository asks before discarding them.
- Saving keeps your place on the page instead of jumping back to the top.
- If `.impulse/project.toml` changed since the tab read it, Save asks: **Reload** or **Save Anyway**. It used to write the tab's older settings over the change.
- A `project.toml` that can't be read shows its error, with **Open File** and **Reload**, instead of looking like a project with no settings that Save would then overwrite.
- The note before saving names settings Impulse doesn't know in the sections it rewrites (`lint` under `[scripts]`), not only comments.
- A script pasted with Windows line endings no longer saves a `project.toml` that can't be read.
- A server every checkout shares on your Mac (MySQL on 3306, Redis on 6379, a mail catcher) keeps its port unless the Compose file publishes it. With Laravel's own `.env`, tasks were connecting to a database port nothing listened on.
- The suggested check script and actions use the project's package manager (`pnpm run lint`, `yarn test`, `bun run test`), not always npm.
- **Dump and load** starts the task's database, gives up after two minutes instead of waiting forever, and runs in fish as well as bash and zsh. A setup script with the earlier command gets the new one when Project Setup opens.
- Switching the database option back to **Nothing** no longer leaves a setup script starting with `&&`.
- Removing a port no longer crashes Impulse.

### Also

- The session is saved every 15 seconds while it changes, so a crash no longer loses the workspaces and tasks opened since launch.
- A History, Review or tool tab shows its own workspace's branch, changes and folder in the titlebar, Changes panel and status bar, not those of the workspace selected before it.
- In the Changes panel, **+** stages a file on the first click.
- Disabled buttons look disabled.

## 0.33.0

**Project settings live in the project.** Project Setup saves into
`.impulse/project.toml`, and every task reads it from the main checkout,
committed or not, so a change reaches the next task as soon as it's
saved. The "Save to: This Mac / The project" choice is gone. Settings an
earlier version saved on this Mac only (`.git/impulse/project.toml`) are
shown on the screen and move into the project on the next save; a file
there that you edited by hand is left alone, with a note naming what it
overrides. See
[Project configuration](https://www.impulse-terminal.app/docs/project-config/).

### Tasks

- Project Setup has one **Ports** section: the Compose file's fixed ports and container names, which **Move them in each task** moves and renames per task without changing the file, beside the ports in `.env`, each showing what task 1 gets.
- Project Setup no longer proposes moving a `.env` port that belongs to a Compose service or another machine (`DB_PORT` beside `DB_HOST=mysql`). Moving it broke the task's connection to its database.
- **Copy into tasks** and **Clone into tasks** take paths of your own, typed or picked. The database's data folder and its Compose service are fields to edit, offered whether or not a database was found.
- Finish Task updates the main checkout even when it has untracked files (an uncommitted `.impulse/project.toml`, say); only changes to tracked files hold it back. If the update would overwrite an untracked file, Finish names it.
- Finishing or archiving a task no longer adds a Scratch workspace beside the workspaces still open.

## 0.32.0

**Running tasks and agents in parallel.** Tasks now get an environment of
their own, see each other, and finish in one step. Two agents can work on
one repository without sharing ports, databases or containers; Impulse
says when their work starts to overlap, tells the agents too, and lands
each task with a merge commit (or pushes it for review) without touching
the main checkout. [Tasks](https://www.impulse-terminal.app/docs/tasks/)
covers all of it, including a section on running agents in parallel.

**Git only.** Impulse no longer talks to GitHub. The titlebar's pull
request chip, the pull request commands, the `pr:` palette mode and
importing review threads from a pull request are gone; everything works
the same on any git host. After a push, the server's own message is
shown, with its link (GitLab's "create a merge request", say) as **Open
Link**. **New Task from Branch…** (the palette's `task:` mode) opens any
branch, local or remote, as a task, and **Open Repository in Browser** and
**Copy Remote URL** replace the per-host links.

**Documentation** is online at
[impulse-terminal.app](https://www.impulse-terminal.app/docs/), with a new
homepage.

### Tasks

- New Task starts from the remote branch (`origin/main`): fetched in the background in trusted folders, with a **Fetch** button otherwise, and a note when your local branch has commits that aren't pushed. A new task's branch no longer tracks its base, so its first push publishes it under its own name.
- Impulse keeps a list of the tasks it made in `.git/impulse/tasks.json`, with each one's base and slot. Worktrees you made yourself are left alone.
- **Project Setup** (File ▸ Project Setup…, or from the New Task sheet) looks through a repository and proposes what its tasks need: files to copy, folders to clone, ports and values, a database, Compose changes, setup, check and archive scripts, and rules for when files change. Save it for this Mac only (`.git/impulse/project.toml`, the default) or for everyone (`.impulse/project.toml`); the local file wins.
- Each task can get ports and values of its own: `[worktrees.ports]`, moved by 100 × the task's slot, and `[worktrees.env]`, with placeholders such as `{task}` and `{slot}`, written into its copy of `.env`. Task terminals and scripts get `IMPULSE_TASK`, `IMPULSE_TASK_SLOT` and `IMPULSE_REPO_ROOT`.
- Dependency folders (`vendor`, `node_modules`) and a database's data folder can be cloned into new tasks, instantly on APFS, with the database's Compose service stopped for a moment. A Compose project can give each task an override that renames its containers and moves its fixed ports.
- When a pull, merge or checkout changes a lock file, or another file named in `[on_change]`, Impulse offers to run its command (`composer install`), and after a merge, the `check` script.
- Workspaces of one repository that change the same files show a warning with the count. Its list names the files, opens them, and checks which would conflict, without touching either folder. A notification says so when two workspaces start to overlap (`task_overlap_notify`).
- **Finish Task…** takes a task from done to landed, in a tab that shows each step: committed, synced with its base (a merge, never a rebase), checked with the `check` script in a terminal, then merged with a merge commit and pushed, or pushed for review. The merge is made in a throwaway folder, so the main checkout isn't touched; it's fast-forwarded afterwards when it's clean, and the task is archived with its branch. The first Finish asks how work lands in the repository and remembers it (`[finish] land`).
- Tasks whose work has landed, squash merges included, are marked "merged". **Archive Merged Tasks…** archives them together, optionally deleting their branches here and on the remote, with one Undo. A task pushed for review gets a **Clean Up…** offer once it's merged.
- **Move Changes to New Task…** moves the main checkout's uncommitted files, or one file from the Changes panel, into a new task, and the main checkout goes back to its last commit for them. Undo puts them back.
- Merging a branch that a task is still working on asks first, naming the agent and the branch's last commit, and merges that commit.
- A workspace row shows ↓ and a count when its branch is behind its upstream; click it to pull.

### Agents

- `impulse tasks` lists the repository's workspaces from the caller's point of view: branches, bases with ahead/behind counts, agents and their state, uncommitted files, and the files each shares with the caller (`--json` for scripts). `impulse tasks wait <task>` waits until that task's agent stops working.
- Claude Code hooks now carry what Impulse knows: a summary of the other workspaces when a session starts, a note when an edited file is also changed in another workspace, a note when a pull or merge brought in changed dependency files, and a question before merging a branch a task is still working on. Each has a setting (`agent_hook_task_summary`, `agent_hook_shared_files`, `agent_hook_dependencies`, `agent_hook_merge_guard`). The Agent Hooks sheet says when installed hooks are out of date: install them again to get these.

### Git

- Abort works after you've edited files during a merge, cherry-pick or revert: when git's own abort refuses, Impulse puts the branch back and restores the work you had before, with Undo.

## 0.31.0

**Documentation.** `docs/` now explains every part of Impulse, with
screenshots: getting started, workspaces and tabs, tasks, the terminal,
agents, git, review, history, the editor, the command palette, project
configuration, the `impulse` CLI, settings and themes, keyboard shortcuts
and accessibility. Help ▸ Impulse Help opens it. The screenshots are
generated from a mock project by `scripts/docs/capture.py`.

### Workbench

- ⌘P (**Go to File…**) opens the palette's file mode from the menu and the palette alike.
- New setting `sidebar_tabs` lists the active workspace's tabs in the sidebar instead of the titlebar. It replaces `tab_bar_position`, which did nothing.
- The sidebar is shown and the previous session restored by default (`sidebar_visible`, `restore_session`).
- The workspaces section resizes by dragging the hairline under it; double-click goes back to fitting the rows.
- Workspaces can be reordered with **Move Up** / **Move Down** in a row's context menu, and the order (Scratch included) comes back with the session.
- Closing a workspace is one undoable step: Undo, ⌘Z or ⇧⌘T reopen it with its tabs. Each "Closed …" notice's Undo reopens its own item.
- Every command has one name in the menus, the palette and Keyboard Shortcuts, and the Git menu commands, Select Blocks and Last Failed Block can be given shortcuts.
- Shortcut hints use the Mac order (⇧⌘P) and menu titles use "…" throughout.
- The New Task, Branches and Agent Hooks sheets fit their content and use the theme's colors.

### Terminal

- Clicking into a terminal, or its input bar, clears its attention mark.
- Typing in the terminal at a prompt goes to the input bar instead of the shell's hidden line.
- While a command runs, the input bar sends what you type as is, and Return on its own answers "press Enter" prompts.
- ⌃C and other control keys reach a running program even right after selecting command blocks.
- → at the end of the line accepts the whole suggestion; ⌥→ accepts one word.
- zsh: history goes to your own `.zsh_history` again (it was written to a temporary file and lost when the tab closed), and a `ZDOTDIR` set in `.zshenv` no longer turns off shell integration.
- The input bar follows the terminal font size, and a program's OSC 21337 status color shows on its tab.

### Editor

- Tab width and indentation from Settings ▸ Automation ▸ File types now apply.
- Commands and formatters on save run with your login shell's `PATH`, accept a `{file}` placeholder, and report failures; quitting waits for them.
- Save & Close and Save when quitting run the whole save (formatter, commands on save, language servers).
- Impulse's shortcuts, such as ⌘D and ⌘G, work while the editor has focus.
- Vim mode understands `:w`, `:q`, `:wq` and `:x`.
- A project's `.impulse/lsp.json` applies to that project and reloads without a restart.
- Vue and Svelte files are highlighted, `.fish` files aren't sent to the bash language server, and `sourcekit-lsp` is listed among the system servers.
- Replace All in the project covers every match, not only the first 500.
- The change peek's Stage saves the file first, as its tooltip says.

### Git, Review and History

- Review can show more or less context: the `review_context_lines` setting and a Context menu in the header (changed lines only up to the whole file).
- Agent turns survive a relaunch: Review Last Agent Turn and Review's "Last agent turn" still work.
- Cherry-Pick, Revert, Keep Current and Take Incoming can be undone.
- Manage Branches ▸ Show History shows that branch.
- Review's comment count, Send and Copy cover the files on screen; Delete All Comments in Repository says how many are elsewhere.
- Folder history lists every commit under the folder.
- Publishing a branch and pushing tags use the branch's remote, named in the menus.
- ⌘↩ and ⇧⌘↩ commit (and push) from the commit message field.
- Old safety snapshots under `refs/impulse/oplog/` are pruned (two weeks, newest 200).
- The diff font follows the editor's font size.

### Tasks and agents

- New Task… started from a task's row branches from the main checkout and puts the folder beside it.
- Check Out Pull Request as Task… copies the same files as New Task… and asks before running the pull request's setup script.
- Archive Task… warns about ignored files it will delete, and its Undo lasts 15 seconds.
- Codex hooks can be removed from the Agent Hooks sheet, and project hooks (`.claude/settings.local.json`) are copied into new tasks.
- A finished agent shows a check mark, so it's told apart from one that needs input without relying on color.
- `impulse status` messages show in the agent list and toolbelt, `impulse split` no longer refuses to run, and the CLI rejects unknown options.
- Forget Trusted Folders and Restrict This Folder also forget trust in `.impulse/project.toml`.

### Settings and themes

- Run in Terminal shortcuts run the command line as typed (pipes, `&&`) in the focused terminal.
- Editing `color_scheme` in `settings.json` applies at once, user theme files with capital letters load, a theme file with a mistake says what's wrong, and the Theme menu shows each theme's name.
- Font zoom (⌘= / ⌘- / ⌘0) applies to every window.
- Keyboard Shortcuts warns about clashes with fixed shortcuts and explains why a key can't be used.
- Out-of-range numbers in `settings.json` are clamped the same way the Settings tab limits them.

## 0.30.0

**Impulse is now a native Mac app.** It was rewritten in Swift (AppKit +
SwiftUI); only the terminal emulation core is still Rust. **Linux is no
longer supported**: the GTK4 app's last packages are on the 0.28.0 GitHub
release, and 0.29.0 is the last version whose source includes it. Release
builds are for Apple silicon (macOS 26 or later).

**Workspace trust.** Opening a folder asks whether to trust it. Until you
do, Impulse runs none of its code on its own: no language servers (some run
a project's build scripts and tools), no formatters or commands on save, no
background fetch. A Restricted item in the status bar brings the question
back; the palette can trust, restrict or forget folders, and a setting
turns the question off. Folders from the saved session and recent
workspaces are trusted on the first launch.

### Terminal IDE redesign

Impulse moves from an Apple-styled tabbed app to a terminal IDE workbench,
with deeper git integration and first-class support for coding agents
running in its terminals. Impulse itself never calls an AI service.

**Workbench**

- Themed workbench chrome: titlebar tabs, a workspaces sidebar, docks and a status bar, with Lucide icons.
- Workspaces (folders with their own tabs), split panes of any surface, and session restore of every window's workspaces, layouts and terminal output.
- A fuzzy command palette with modes: files, `>` commands, `:` line, `%` text, `@` / `#` symbols, `b:` branches, `t:` tabs, `w:` workspaces, `h:` history, `pr:` pull requests, `set:` settings, `a:` project actions.
- Settings and Keyboard Shortcuts as tabs, described by one catalog (which also validates `settings.json` in the editor).
- Quick terminal on a global shortcut (off by default).
- Closing a tab or pane can be undone with ⌘Z for ten seconds; toasts and sheets replace blocking alerts.
- Sidebar panel shortcuts work like VS Code's: ⇧⌘E Files (new), ⇧⌘F Search, ⌃⇧G Changes; pressed again while the panel has the keyboard, they go back to the active tab.
- Tooltips show after half a second.

**Terminal**

- A multi-line command editor for input, with shell highlighting, history (Ctrl-R), completions for subcommands, options, branches, scripts and paths, and an underline on commands the shell can't run.
- Optional: ask fish for completions (`complete -C`) alongside the built-in ones.
- Command blocks: inline status, keyboard selection, bookmarks, a toolbar, and copy/send actions.
- Find with match counts and case/word/regex toggles; hints mode for URLs, paths, commit SHAs and ports in output.
- Persistent command history, desktop notifications for background terminals, listening ports per workspace, and iTerm2 session status (OSC 21337).
- The kitty keyboard protocol for programs that ask for it.
- Services: terminal selections work with the Services menu; "New Impulse Workspace Here" in Finder.

**Agents**

- Impulse notices coding agents in its terminals (Claude Code, Codex, Gemini CLI, Aider, opencode, Amp, Copilot CLI and more) and shows what they're doing.
- Each agent turn is checkpointed: review it, restore the files from before it, or send review comments back.
- A composer (⌘I) and toolbelt for agents; send code, files and command output to them.
- Task worktrees (`../<repo>.worktrees/<branch>`), agent hooks, session resume after a restart, and the `impulse` command-line tool.

**Git**

- A Changes panel with a commit composer and full keyboard control.
- A rebuilt, native review: navigator, scopes (unstaged, staged, branch, commit, range, stash, last agent turn, since last review), syntax-colored unified and split diffs, hunk and line staging, comments, and imported pull request threads.
- Live change marks in the editor with a peek, inline blame, and a side-by-side diff view you can edit.
- History with a commit graph, compare, filters (`author:`, `path:`, `since:`, `until:`) and fork-point dimming.
- Branch switching and management, undoable stash drop/pop, merge-conflict resolution in the editor (or by an agent), and GitHub pull requests through `gh`.
- A Git menu and palette commands: fetch (one or all remotes), pull with a chosen strategy, push, force push with lease, stash/pop, and undo last commit.
- Tags: create lightweight or annotated tags from History or at HEAD (the next version is suggested), optionally pushed on creation; push, delete locally or on the remote from a tag's menu.
- Merge and rebase from History and the branch manager, with Undo; open commits, tags and branches on GitHub, GitLab, Bitbucket, Codeberg or Azure DevOps.
- Git settings: pull strategy, `--follow-tags`, push new tags, and background fetch.
- Writes go through the git CLI; reads stay on libgit2.

**Editor and language servers**

- Problems panel, go to symbol in file or project, project-wide replace with a preview, and Markdown preview beside the editor with Run buttons on shell blocks.
- Language servers: cross-file renames and code actions applied across files with one Undo, commands and `codeAction/resolve`, `workspace/applyEdit`, document highlights, inlay hints (with a setting), type definition, implementation, server messages and progress. sourcekit-lsp serves Swift.
- Requests no longer queue behind each other, and every server for a language sees opened documents.
- Servers start in the background, get the files opened before they were up, and come back after a crash (with a growing delay); a file open in two windows is one document to them.
- Monaco 0.57.

**Accessibility**

- VoiceOver can read terminal text; agent status changes are announced.
- Reduce Motion and Increase Contrast are honored; keyboard-focused lists show a focus ring.

**Fixes**

- Edit ▸ Undo/Redo now reach text fields and the window (they sent a selector nothing implemented).
- Monaco could only edit its own file, so renames that touched other files failed.
- Editor files are never lost to the disk: files that aren't UTF-8 stay closed instead of opening empty, byte-order marks are kept, saving through a symlink writes its target, and a file changed on disk (by an agent, git or another app) is never silently overwritten or replaced — saving asks, and unsaved edits are kept with a notice.
- Pasted text can't end a bracketed paste early and run commands; pasting or dropping on a terminal whose input bar owns input fills the input bar.
- Live output keeps drawing after scrolling; a synchronized update left open by a program that died no longer freezes the terminal.
- Shell integration: bash records the commands you run (not its PROMPT_COMMAND hooks) and reads your login profile; folders and commands with non-ASCII names are tracked correctly; terminals get a UTF-8 locale.
- Markdown preview links and terminal OSC 8 links can no longer open arbitrary apps or pages that run commands.
- Git: reverting a hunk applies to the right block, partial staging refuses non-UTF-8 files instead of corrupting them, file names are never treated as globs, commit messages keep lines starting with #, and destructive actions don't run without their safety snapshot.
- Language servers, node and npm are found when Impulse is started from the Dock.
- Command block separators stay on their prompts when a resize rewraps long lines (opening an editor beside a terminal, for one).
- Clicking a short commit hash in terminal output selects that commit in History.
- A narrow terminal pane drops whole context chips instead of cutting the last one in half.
- Diagnostics were drawn a line and a column late.
- Workspace edits from a language server are refused when the file changed after the server computed them, instead of landing in the wrong places.
- Text a program prints can no longer pose as a command: command text needs the terminal's shell-integration nonce to reach blocks, Rerun, completions or history.
- Terminals stay responsive under floods of output, and shells no longer look like they run in Alacritty.
- Typing in the input bar and Tab completion don't block the window on the filesystem, git or fish.
- Git: timeouts stop hooks and ssh along with git, and long local operations (an LFS checkout) aren't cut off; background fetch no longer holds up staging and committing; stash review shows the untracked files a stash carries; agent-turn snapshots no longer take the index lock.
- History doesn't mix branches when switching scope mid-load; an agent turn that ends quickly still gets its end snapshot; the Branch Manager's confirmations, errors and Undo show on top of it.
- gh calls time out, and the login PATH includes what `.zshrc` / `config.fish` add.
- libgit2 1.9.7 (security fixes); highlight.js 11.12.
- Review and History: the file list's Viewed checkbox works, and a line's hover no longer sticks while scrolling.
- History's commit list has the keyboard when it opens, so ↑/↓ work right away.

## 0.29.0

The last release with the Linux (GTK4) app.

### macOS — Terminal backend migration and polish

**Breaking**

- **macOS minimum is now Tahoe (26.0).** Bumped from Sonoma (14). Required for modern AppKit APIs (`NSView.displayLink`) and to align the Swift deployment target with the Rust FFI build target, which eliminates linker warnings at build time.

**Terminal**

- Replaced SwiftTerm with an in-tree `impulse-terminal` backend wrapping `alacritty_terminal`, rendered via CoreText/CoreGraphics in `TerminalRenderer.swift`. Shell integration (OSC 133, OSC 7) is implemented via a custom PTY read thread and `OscScanner`.
- Custom NSView-based renderer with a `CADisplayLink`-driven refresh loop, run-based CoreText drawing, exact per-glyph cell positioning, and a binary grid snapshot buffer for zero-copy cell reads.
- Regex-based terminal search via alacritty's search engine.
- Live theme recoloring: changing theme applies to running terminals instantly.
- Split terminals no longer go black when a pane exits.

**Terminal settings that now actually take effect at runtime**

- Cursor shape (block/beam/underline)
- Cursor blink (with 0.5s timer, resets on keyboard input)
- `terminalBell` gates the bell beep
- `terminalBoldIsBright` substitutes palette 8-15 for bold ANSI 0-7
- `terminalScrollOnOutput` auto-follows output when not scrolled back
- Cursor color derived from the theme's foreground (previously hardcoded)
- Scrollback, shape, and blink are now set at creation and refreshed on any settings change

**Terminal input / selection**

- Mouse click/drag/release forwarded to the PTY as SGR or X10 escape sequences when the program enables mouse reporting (`CSI ? 1000 / 1002 / 1006`), including modifier flags. Restores tmux mouse mode, vim visual mouse selection, and clicks in TUI apps (fzf, lazygit).
- `NSTextInputClient` implementation for dead keys and IME composition. Marked text is drawn as an underlined overlay at the cursor position, and `firstRect(forCharacterRange:)` returns the cursor cell in screen coordinates so the IME candidate window anchors correctly.
- Right-click context menu with Copy / Paste / Select All / Clear.
- Wide-character (East Asian fullwidth) text now advances 2 columns correctly; subsequent characters on the same row stay aligned with the grid.

**Hyperlinks (OSC 8 + auto-detection)**

- OSC 8 hyperlinks tracked via a new `HYPERLINK` cell flag bit and resolved via `impulse_terminal_hyperlink_at(col, row)` FFI.
- Plain URL auto-detection scans each row with a `https?://…` regex on hover, trims trailing punctuation, and handles wide-char spacer cells.
- Hover shows a pointing-hand cursor and an underline across the detected range. Cmd+Click opens the URL in the default handler via `NSWorkspace`.

**Box-drawing characters**

- Added 50+ box-drawing characters rendered as primitives instead of font glyphs: eighth blocks (`▁▂▃▅▆▇` / `▉▊▋▍▎▏`), shade blocks (`░▒▓`), and all quadrant combinations (`▖▗▘▙▚▛▜▝▞▟`). Improves alignment for charts, progress bars, and TUI frames.

**File tree performance**

- Replaced the recursive SwiftUI `FileNodeView` with a flat `FlatFileRowView` rendered in a single `LazyVStack`. Only visible rows are materialized — previously all expanded nodes had live SwiftUI views, which caused major slowdowns at ~50+ expanded folders.
- `loadChildren()` moved off the main thread to eliminate UI hitches on expansion.
- Git status mutations on individual nodes no longer trigger re-renders of the entire expanded tree.
- Filesystem watcher changes now sync to the SwiftUI sidebar so externally created/renamed/deleted files appear immediately (previously only the hidden AppKit tree saw them until a manual refresh).

**Build / tooling**

- Swift package tools version bumped to 6.2 (required for `.macOS(.v26)`). Swift language mode pinned to `.v5` to avoid strict concurrency regressions on existing AppKit delegate code.
- `MACOSX_DEPLOYMENT_TARGET=26.0` exported in `impulse-macos/build.sh` before the Cargo FFI build, so Rust-compiled objects link cleanly against the Swift target with no "built for newer version" linker warnings.
- `LSMinimumSystemVersion` in the `.app` Info.plist bumped from 13.0 to 26.0.
- Fixed three clippy warnings: `if_same_then_else` in `theme.rs`, `redundant_guards` in `lsp.rs`, and `large_enum_variant` in `protocol.rs` (Boxed `EditorOptions` in `EditorCommand::UpdateSettings`).
- `CADisplayLink` replaces the deprecated `CVDisplayLink` API in the terminal renderer.
- Migrated to the flat `FlatTreeEntry` architecture for the SwiftUI file tree.

### Known limitations (in 0.29.0)

- **Terminal scrollback size only takes effect on new terminals.** Changing `terminalScrollback` in settings does not resize the buffer of already-running terminals (alacritty allocates the scrollback ring at `Term::new()` and does not expose a runtime resize API). Restart the tab or open a new terminal to apply the new size.
- **Cursor shape override is unconditional.** The user's `terminalCursorShape` preference is applied at the renderer layer and overrides any ANSI `DECSCUSR` escape sequence from running programs. Vim users who rely on per-mode cursor shape switching in insert/normal modes will see the same shape throughout. A future release will track program overrides separately so user preference acts as the default rather than a hard override.
- **OSC 133 prompt/command events are captured but not wired to UI.** The backend emits `PromptStart`, `CommandStart`, and `CommandEnd` events (visible in the CWD tracking path), but jump-to-prompt keybindings and exit-code display are not yet implemented. Requires exposing alacritty's absolute scrollback-line indices through the FFI so prompt positions survive scrolling.
- **Settings migration is additive only.** Users upgrading from pre-0.20 releases will keep their old persisted values for `terminalScrollOnOutput` and `terminalBoldIsBright` (both `false` in the previous default). New installs get `true` for both. Flip them in Settings → Terminal if you want the new defaults on an existing install.

---

Prior releases were not tracked in a formal changelog. See the [git history](https://github.com/dowilcox/impulse/commits/main) and [GitHub Releases](https://github.com/dowilcox/impulse/releases) for earlier changes.
