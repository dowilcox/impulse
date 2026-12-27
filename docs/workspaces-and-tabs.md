# Workspaces, tabs and panes

An Impulse window holds workspaces, each workspace holds tabs, and a tab can be split into panes. This page covers all three, plus the Activity Rail and the sidebar panels it opens, closing and reopening tabs, session restore, multiple windows, the quick terminal and the status bar.

## How a window is organized

- A **workspace** is a folder you work in (or Scratch, for everything else). Each one has its own tabs, file tree and git state, and a place in the sidebar's Workspaces panel.
- The **tab strip** in the titlebar shows the active workspace's tabs (or the sidebar lists them, when [tabs are in the sidebar](#tabs-in-the-sidebar)). Switching workspaces swaps the whole set.
- A **tab** shows one surface (a terminal, an editor, Review, History, Settings…) or several side by side as **panes**.

## Workspaces

### Folder workspaces

Opening a folder makes it a workspace. [Getting started](getting-started.md#open-a-project) lists the ways to do that. In a folder workspace:

- The file tree stays on the folder, wherever its terminals `cd`.
- The titlebar, status bar and Changes panel follow the folder's repository.
- New terminal tabs start in the folder.
- Opening the same folder again switches to its workspace instead of opening a second copy.

Folders you open are remembered (until you run **Clear Recent Workspaces**) and offered in the palette's workspace list, so you can reopen them by name.

### The Scratch workspace

Scratch is for terminals that don't belong to a project. Every window starts in it. Its file tree and git state follow the active tab: a terminal's current folder, or the folder of the file you're editing. In the sidebar it says `follows tab` where a folder workspace shows its branch.

New terminals in Scratch start in your home folder, or in the folder set as **Scratch folder** (`scratch_directory`) in Settings ▸ General ▸ Workspaces.

When a window has nothing but its first, untouched terminal in Scratch, opening a folder replaces it. Once you've used that terminal (or renamed Scratch), Scratch stays beside your folders until you close it like any workspace. Closing the last folder workspace brings Scratch back, since a window always keeps one workspace.

Press ⌃⌘N (**File ▸ Scratch Workspace**, Ctrl+Alt+Shift+N on Linux) to go to Scratch from anywhere. If the window has none, because you closed it or a folder took its place, it's made again, last in the sidebar, with a fresh terminal. A window has one Scratch at most: pressing it again shows the same one.

### Switching workspaces

- Click a workspace in the sidebar's [Workspaces panel](#the-workspaces-panel) (⌃⌘W).
- Press ⌃⌘O (**File ▸ Switch Workspace…**), or click the workspace name in the titlebar, to pick one in the [command palette](command-palette.md#workspaces-w).
- Choose a tab that belongs to another workspace (from the palette's `t:` list).

Each workspace remembers the tab you last had selected and returns to it.

### The Workspaces panel

The Workspaces panel lists the window's workspaces: the one you're in as a card at the top, and the others under **Switch Workspace**. Open it with the first button in the [Activity Rail](#the-activity-rail), ⌃⌘W (**View ▸ Show Workspaces**, Ctrl+Alt+W on Linux) or ⌥⌘1 (Ctrl+1). Its header shows how many workspaces the window has and a **New Task** button.

![The Workspaces panel: the active repository's card with its checkout, agents, tasks and tabs, and the window's other workspaces below it](images/workspaces-and-tabs-sidebar.png)

#### The active workspace's card

The card's header has an accent mark at its left edge and shows:

| Part        | Meaning                                                                                                                                                              |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Icon        | A folder with a git mark for a repository, a plain folder otherwise, a terminal for Scratch.                                                                         |
| Name        | The folder name, or the name you gave it.                                                                                                                            |
| Task labels | **Ready to finish**, **Finish paused**, "merged", or a warning sign with the number of files another workspace changes too. See [Tasks](tasks.md#tasks-in-the-sidebar). |
| Port        | The first port a program in the workspace listens on, such as `:3000`. Hover to list them all.                                                                        |
| ↓ and a count | The branch is behind its upstream. Click it to pull.                                                                                                                |
| Line counts | Lines added and removed in uncommitted changes, such as `+42 −7`.                                                                                                     |
| Branch      | The repository's branch (or the commit, when detached). Scratch shows `follows tab`.                                                                                  |

Under the header are:

- **Agents** running in the workspace. A working one shows how long it has worked, one that waits for you has an **Answer** button, and a finished one says so until you've looked at it. Click an agent to go to its terminal.
- **The repository's other workspaces**, such as its [tasks](tasks.md), with their status, changes, and a **Finish** button on tasks.
- **Open tabs**, except terminals already listed as agents. Click a tab to go to it, double-click it to keep a [preview tab](#preview-tabs), drag it to reorder, or right-click it for the same menu as in the tab strip. Hover over it for its close button.

A card stands for a repository: when you're in a task, its main checkout still heads the card, and the task is listed below. To fold the card down to its header, choose **Collapse** from its context menu; click the chevron, or choose **Expand**, to open it again. Going to a workspace in a collapsed repository expands it.

#### Switch Workspace

The window's other workspaces are one line each: the name, then the most useful fact at the right. That's the number of tabs that need your attention, else the branch, else how many tabs it has. A dot marks a workspace that needs you, and a turning ring one whose agents are working. Tasks are indented under their repository. Click a row to switch to it. With no other workspaces open, the section isn't shown.

**New Workspace** at the bottom of the panel opens a folder as a workspace.

Hover over a workspace for its folder, branch, number of changed files and number of tabs.

A tab needs attention when its terminal rang the bell, a program sent a notification, a long command finished in the background, or an agent is waiting for you. Selecting the tab or clicking into the terminal clears it. See [Terminal](terminal.md) and [Agents](agents.md).

### Worktrees of one repository

Workspaces that are worktrees of the same repository stay together, with the main checkout first. For example, `fix-elevation` (a [task worktree](tasks.md) at `~/Code/trailhead.worktrees/fix-elevation`) is listed in the `trailhead` card while you're in either of them, and indented under **trailhead** in **Switch Workspace** while you're somewhere else.

### The workspace context menu

Right-click a workspace for its context menu. Items that don't apply to it aren't shown.

| Item                            | What it does                                                                                                            |
| ------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| **Finish Task…**                | For a task: land its work and archive it. See [Tasks](tasks.md#finish-a-task).                                          |
| **New Task…**                   | Start a task worktree from this workspace's repository (repositories only).                                             |
| **Move Changes to New Task…**   | For a main checkout with uncommitted files: move them into a new task. See [Tasks](tasks.md#move-work-into-a-new-task). |
| **Project Setup…**              | Open [Project Setup](project-config.md#project-setup) for this workspace's repository (repositories only).              |
| **Open Folder as Workspace…**   | Choose another folder to open.                                                                                          |
| **Rename…**                     | Give the workspace a name of its own.                                                                                   |
| **Reveal in Finder**            | Show the folder in Finder (not for Scratch). On Linux it's **Show in File Manager**.                                    |
| **Copy Path**                   | Copy the folder's path (not for Scratch).                                                                               |
| **Collapse** / **Expand**       | Hide or show what's listed under the workspace.                                                                         |
| **Move Up** / **Move Down**     | Move the workspace one place in the sidebar.                                                                            |
| **Archive Task…**               | For a worktree: archive it. First in the menu once the task is merged. See [Tasks](tasks.md).                           |
| **Archive Merged Tasks…**       | Archive the repository's merged tasks together. See [Tasks](tasks.md#archive-merged-tasks).                             |
| **Close Workspace**             | Close the workspace and all its tabs. Scratch has it while the window has other workspaces.                             |

### Renaming a workspace

Choose **Rename…** from its context menu, or run **Rename Workspace…** from the palette for the active workspace. Type a name and click **Rename**. Leave the field empty to go back to the folder's name. The name is saved with your session.

### Closing a workspace

Choose **Close Workspace** from its context menu, or run **Close Workspace** from the palette for the active one. Impulse asks about unsaved files and running commands first, as it does when [closing a tab](#closing-tabs-and-undo). Then every tab in the workspace closes and Impulse shows the workspace you used before it.

A notice then says, for example, "Closed workspace trailhead". For ten seconds its **Undo ⌘Z** button, or ⌘Z, brings the workspace back with its tabs, in its old place in the sidebar (on Linux the button reads **Undo**, and Ctrl+Z stays with the shell); after that, ⇧⌘T (**File ▸ Reopen Closed Tab**) does the same while the workspace is the last thing you closed. See [Getting a tab back](#getting-a-tab-back).

Closing a workspace's last tab also closes the workspace, as long as the window has another one. The window's last workspace never goes away: closing its last tab gives you a fresh terminal.

### Reordering workspaces

New workspaces are added at the bottom of the list. To move one, drag its card or row: a picture of it follows the pointer and a line shows where it will land. Dragging doesn't switch to that workspace.

A repository's workspaces move together. A task can be dragged to another place among its repository's tasks, but the main checkout stays first; dragged to another repository's place, a task takes its whole group along.

You can also choose **Move Up** or **Move Down** from a workspace's context menu (they're dimmed at the top and bottom of the list). The order is saved with your session.

## Tabs

### The tab strip

The tab strip in the titlebar shows the active workspace's tabs.

![The tab strip: a pinned terminal shown as an icon, a terminal, an editor with an unsaved-changes dot, an italic preview tab, and a split tab with a pane count](images/workspaces-and-tabs-tab-strip.png)

A tab shows:

- **An icon.** A terminal icon (in the accent color on the selected tab, and drawn in a square while a program such as `vim` owns the terminal), the file's icon for an editor, an agent's status glyph while an agent runs in it, a progress ring while a program reports progress, or a colored dot when a program sets its own status.
- **A title.** Italic for a [preview tab](#preview-tabs). When two or more open editor tabs in the same workspace share a filename (such as `src/api/mod.rs` and `src/ui/mod.rs`), Impulse automatically prepends the shortest unique parent directory (`api/` and `ui/`) in muted text. A file with unsaved changes has `*` after its name. While an agent works in the tab, how long it has worked follows the title, such as `(4m)`. Long titles are cut off at 260 points.
- **A pane count** when the tab is split, with a different icon while one pane is [zoomed](#zooming-a-pane).
- **On the right:** a close button while you hover, otherwise a dot when it needs attention (unless it's selected) or has unsaved changes.

The selected tab has an accent underline. When tabs extend past the strip's width, subtle edge fades indicate off-screen tabs and the strip scrolls sideways while keeping the selected tab in view. The strip starts where the content does, in line with the sidebar's edge. The **+** opens a new terminal tab. With more than one tab, the **⌄** button beside it lists all of the workspace's tabs (with dirty/attention markers), with **Search Tabs…** for the `t:` tab picker. Any empty pixel of the titlebar drags the window or zooms it on double-click.

Hover over a tab for its full title, its folder and its branch.

### Tabs in the sidebar

To list tabs down the side instead of across the titlebar, turn on **List tabs in the sidebar** (`sidebar_tabs`) in Settings ▸ General ▸ Sidebar. While the [Workspaces panel](#the-workspaces-panel) is showing, the titlebar then has no tab strip: the active workspace's tabs are in its card, followed by a **New Tab** row. When you hide the sidebar (⌘B) or show another panel, the tab strip comes back to the titlebar.

### Opening tabs

| To open                                | Do this                                                                                                                                      |
| -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| A terminal                             | ⌘T (**File ▸ New Tab**) or the **+** in the strip. It starts in the workspace's folder (Scratch: the Scratch folder).                        |
| An untitled file                       | ⌘N (**File ▸ New File**).                                                                                                                    |
| A file                                 | Click it in the [Files panel](#files-panel) (⇧⌘E), use **File ▸ Open…** (⌘O), or find it in the [command palette](command-palette.md).             |
| Settings, Keyboard Shortcuts, Problems | ⌘, for Settings, ⌥⌘, for Keyboard Shortcuts, ⌃⌘M for Problems. Each opens as a tab, one per window; opening it again shows the existing tab. |
| Review and History                     | ⇧⌘G and ⇧⌘H. See [Review](review.md) and [History](history.md).                                                                              |

New tabs open right after the selected one and are selected. A file that's already open isn't opened twice: Impulse shows its tab.

### Switching tabs

- Click a tab.
- ⌘1 to ⌘9 select the first nine tabs of the active workspace (**Window ▸ Tab 1** to **Tab 9**).
- ⌃⇥ and ⌃⇧⇥ (**Window ▸ Show Next Tab** and **Show Previous Tab**) cycle through the active workspace's tabs.
- In the palette, `t:` lists every tab in the window, in every workspace. See [Command palette](command-palette.md#tabs-t).

### Preview tabs

A single click on a file in the Files panel shows it in a preview tab, with an italic title. The next single click on another file reuses that tab instead of opening a new one, so browsing doesn't leave a trail of tabs. A preview tab becomes a normal tab when you:

- double-click the file in the Files panel, or double-click the tab,
- edit the file,
- pin the tab or split it.

To turn preview tabs off, so every click opens a normal tab, turn off **Preview files from the file tree** (`editor_preview_tabs`) in Settings ▸ Editor ▸ Behavior.

### Pinning tabs

Choose **Pin Tab** from a tab's context menu. A pinned tab shrinks to its icon and has no close button. New tabs open after the pinned ones. Closing a pinned tab (with ⌘W or **Close Tab** in its menu) asks first; **Close** unpins and closes it. Choose **Unpin Tab** to make it a normal tab again. Pins are saved with your session.

### Reordering tabs

Drag a tab left or right in the strip; the other tabs move aside. Drop it on the empty space after the last tab to move it to the end. Tabs listed in the Workspaces panel can be dragged up and down the same way. Tabs stay in their workspace: you can't drag them to another workspace or window.

### The tab context menu

Right-click a tab:

| Item                             | What it does                                                                                                     |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| **Pin Tab** / **Unpin Tab**      | See [Pinning tabs](#pinning-tabs).                                                                               |
| **Close Tab**                    | Close the whole tab, every pane in it.                                                                           |
| **Move into Current Tab, Right** | Move this tab's contents into the selected tab, as panes to the right. Only on tabs other than the selected one. |
| **Move into Current Tab, Below** | The same, below.                                                                                                 |
| **Even Out Panes**               | On the selected tab when it's split: make its panes equal sizes.                                                 |
| **Move Pane to New Tab**         | On the selected tab when it's split: move its focused pane into a tab of its own.                                |
| **New Tab**                      | Open a terminal tab.                                                                                             |

## Split panes

A tab can show several surfaces at once: terminals next to each other, an editor beside the terminal running your dev server, or a Review beside an agent. Any kind of surface can be a pane.

![A split tab: a terminal running npm run dev on the left, src/server.ts in the editor on the right, and a second terminal below it; the focused pane has an accent line along its top and the others are dimmed](images/workspaces-and-tabs-split-panes.png)

The focused pane has an accent line along its top edge and the other panes are dimmed. The input bar moves into whichever terminal pane has focus.

### Pane headers and rearranging splits

By default, split tabs show a compact 28-point header bar above each pane (**Pane headers**, `pane_headers` in Settings ▸ General ▸ Window: `splits` by default, or `always` / `never`):

- **Left:** the surface icon (or live coding-agent status glyph), a concise title (workspace-relative file path for editors, agent name and state or abbreviated folder for terminals), and a dirty or needs-attention indicator. On editor panes, when [breadcrumbs](editor.md#breadcrumbs) are also enabled, the pane header and breadcrumb bar merge into a single row so vertical height is never doubled.
- **Right** (shown on focus or header hover): **Zoom / Unzoom**, **Split Right**, **Split Down**, and **Close Pane** buttons targeting that pane directly.
- **Drag to rearrange:** drag a pane's header onto another pane in the same tab. Dropping on the outer edge (left, right, top or bottom) re-splits on that side; dropping in the center swaps the two panes in place.
- **Extract to tab:** drag a pane's header onto the titlebar's tab strip, or the empty space beside it, to move that live pane into its own tab without restarting its terminal or losing editor state.

### Splitting

| Command         | Shortcut | Result                                                                  |
| --------------- | -------- | ----------------------------------------------------------------------- |
| **Split Right** | ⌘D       | A new terminal to the right of the focused pane, in that pane's folder. |
| **Split Down**  | ⇧⌘D      | A new terminal below the focused pane.                                  |

These are in **View ▸ Panes** and in the palette. In an editor, ⌘D adds the next occurrence of the selection instead, as in VS Code. Other ways to make panes:

- **Open to the Side** in a file's context menu in the Files panel, or ⌥-click the file, opens it in a pane to the right.
- **Move into Current Tab, Right** or **Below** in a tab's context menu joins that tab into the selected one.
- `impulse split right` or `impulse split down` in a terminal, optionally followed by a command to run. See [Command-line tool](cli.md).
- [Project actions](project-config.md) set to open `right` or `down`.

### Moving between panes

- Click anywhere in a pane to focus it.
- ⌥⌘← ⌥⌘→ ⌥⌘↑ ⌥⌘↓ (**Focus Pane Left**, **Focus Pane Right**, **Focus Pane Above**, **Focus Pane Below**) move to the neighboring pane. On Linux they have no shortcut by default, since the desktop uses Ctrl+Alt with the arrows; give them one in Keyboard Shortcuts. In an editor, ⌥⌘↑ and ⌥⌘↓ add a cursor instead, as in VS Code.
- **Next Pane** and **Previous Pane** cycle through the panes in order. They have no shortcut until you give them one in [Keyboard Shortcuts](keyboard-shortcuts.md).

### Resizing panes

- Drag the line between two panes. Panes can't get smaller than 80 points.
- Double-click the line to even out the panes in the split it belongs to.
- ⌃⌘← ⌃⌘→ ⌃⌘↑ ⌃⌘↓ (**View ▸ Panes ▸ Grow Pane Left**, **Grow Pane Right**, **Grow Pane Up**, **Grow Pane Down**) grow the focused pane in steps. On Linux they have no shortcut by default either.
- ⌃⌘= (**Even Out Panes**) makes every pane in the tab equal.

### Zooming a pane

⇧⌘↩ (**Zoom Pane**) fills the tab with the focused pane and hides the others; press it again to bring them back. In an editor, ⇧⌘↩ inserts a line above instead, so use **View ▸ Panes ▸ Zoom Pane** there. While a pane is zoomed, the tab's pane count shows a maximize icon.

### Moving a pane to its own tab

**Move Pane to New Tab** (in **View ▸ Panes**, the palette, or the selected tab's context menu) takes the focused pane out of the split and opens it as a tab of its own.

### Closing panes

⌘W closes the focused pane of a split tab; when one pane is left, the tab becomes a plain tab again. **Close Tab** in the tab's context menu closes every pane at once. When the shell in a terminal exits (`exit` or ⌃D), its pane closes, or its tab when the tab isn't split.

Splits, their sizes and the focused pane are saved with your session.

## The sidebar

The sidebar has two parts: the **Activity Rail**, a narrow strip of icons at the window's left edge, and beside it the **panel** you chose there.

### The Activity Rail

| Button            | Panel                                                          | Shortcuts (macOS) | Shortcuts (Linux)             |
| ----------------- | -------------------------------------------------------------- | ----------------- | ----------------------------- |
| Workspaces & Tasks | [Workspaces](#the-workspaces-panel)                           | ⌥⌘1, ⌃⌘W          | Ctrl+1, Ctrl+Alt+W            |
| Files             | [The file tree](#files-panel)                                  | ⌥⌘2, ⇧⌘E          | Ctrl+2, Ctrl+Shift+E          |
| Git Changes       | [Staging and committing](#changes-panel)                       | ⌥⌘3, ⌃⇧G          | Ctrl+3, Ctrl+Alt+Shift+G      |
| Git History       | [The repository's commits](#history-panel)                     | ⌥⌘4, ⌃⌘H          | Ctrl+4, Ctrl+Alt+H            |
| Search            | [Find in the project](#search-panel)                           | ⌥⌘5, ⇧⌘F          | Ctrl+5, Ctrl+Shift+F          |
| Agent Activity    | [Agent Activity](agents.md#agent-activity), with its Activity Scope panel | ⌥⌘6, ⇧⌘A | Ctrl+6, Ctrl+Alt+A            |
| Settings          | Opens [Settings](settings-and-themes.md) in a tab              | ⌘,                | Ctrl+,                        |

The Git Changes button has a badge with the number of changed files, and the Agent Activity button one with how much is waiting for you. The panels are also in **View ▸ Sidebar Panels**.

- **Click a button** to show its panel. Click the one that's already showing to hide the sidebar.
- **Press a panel's shortcut** to show it and give it the keyboard. Pressed again while the panel has the keyboard, it sends you back to the selected tab. The Workspaces panel leaves the keyboard in your tab.
- **Agent Activity** opens over the window's content, and the same button or shortcut closes it again and brings back the panel you had.

The bottom of the Files, History and Search panels keeps your agents and servers in view: the first port something listens on (click it to open it in your browser; "by agent" when an agent started it), how many tasks are active (click for the Workspaces panel) and how many agents are waiting (click for Agent Activity).

### Showing, hiding and resizing

- ⌘B (**View ▸ Toggle Sidebar**), or the sidebar button at the left of the titlebar, shows and hides the rail and its panel together.
- Drag the panel's right edge to resize it (between 180 and 520 points). Double-click the edge to go back to the default width, 272 points.
- Each window remembers whether its sidebar is shown and how wide it is. A new window starts with the sidebar shown at its default width, unless `sidebar_visible` or `sidebar_width` in `settings.json` says otherwise.

### Files panel

The Files panel is the file tree of the active workspace's folder (in Scratch, the active tab's folder). Folders come first, then files, alphabetically. Files whose names start with a dot, such as `.env` or `.impulse/`, are hidden until you turn on **Show hidden files** (`sidebar_show_hidden`) in Settings ▸ General ▸ Sidebar.

![The Files panel for trailhead: src, src/lib and test expanded; cache.ts, forecast.ts and server.ts in the modified color with M; the untracked metrics.ts and metrics.test.ts with ?; and the panel's buttons and filter at the top](images/workspaces-and-tabs-files-panel.png)

#### Opening files

| Action              | Result                                      |
| ------------------- | ------------------------------------------- |
| Click a file        | Shows it in a [preview tab](#preview-tabs). |
| Double-click a file | Opens it in a normal tab.                   |
| ⌥-click a file      | Opens it in a pane to the right.            |
| Click a folder      | Expands or collapses it.                    |

Images open in an image preview tab. Binary files and files that aren't UTF-8 text stay closed; a notice offers **Open in Default App**.

#### Keyboard

After ⇧⌘E the tree has the keyboard:

| Key | Action                                                             |
| --- | ------------------------------------------------------------------ |
| ↑ ↓ | Move the selection.                                                |
| →   | Expand a folder; on an expanded folder, move to its first item.    |
| ←   | Collapse a folder; otherwise move to the parent folder.            |
| ↩   | Open the selected file, or expand or collapse the selected folder. |

#### Header buttons

The header names the workspace and has:

| Button                   | What it does                                                                                                         |
| ------------------------ | -------------------------------------------------------------------------------------------------------------------- |
| **New File**             | Asks for a name and creates the file in the selected folder (or the selected file's folder, or the top of the tree). |
| **New Folder**           | The same, for a folder.                                                                                              |
| **Collapse All Folders** | Collapses every folder.                                                                                              |
| **Refresh File Tree**    | Reads the tree from disk again, keeping open folders open.                                                           |

#### Filter the tree

Type in the field under the header to narrow the tree to paths that contain every word you type, in any case. The folders above a match stay, so you can see where it is. The filter looks through the folders you have open in the tree; to find any file in the project, press ⌘P. Esc clears the filter, and pressed again returns you to your tab.

#### Git status

In a repository, file names take the color of their git status, with a letter at the right:

| Letter | Status                |
| ------ | --------------------- |
| `M`    | Modified              |
| `A`    | Added (staged as new) |
| `?`    | Untracked             |
| `D`    | Deleted               |
| `R`    | Renamed               |
| `C`    | Conflicted            |

Files that git ignores, such as `node_modules` or an ignored `.env`, are shown dimmed. The file open in the selected editor tab is highlighted.

#### Context menu

Right-click an item:

| Item                            | Shown for     | What it does                                                                                                                                                                                            |
| ------------------------------- | ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **New File…** / **New Folder…** | Folders       | Create an item inside the folder.                                                                                                                                                                       |
| **Open to the Side**            | Files         | Open in a pane to the right.                                                                                                                                                                            |
| **Mention in Agent**            | Files         | Send `@` and the file's path to the coding agent most likely meant. See [Agents](agents.md).                                                                                                            |
| **Show History**                | Both          | The file's or folder's commits in [History](history.md).                                                                                                                                                |
| **Reveal in Finder**            | Both          | Show it in Finder. On Linux it's **Show in File Manager**.                                                                                                                                              |
| **Copy Path**                   | Both          | Copy the full path.                                                                                                                                                                                     |
| **Copy Relative Path**          | Both          | Copy the path relative to the top of the tree, such as `src/lib/cache.ts`.                                                                                                                              |
| **Open with Default App**       | Files         | Open in the app your system uses for it.                                                                                                                                                                |
| **Open Changes**                | Changed files | Open [Review](review.md) on the file's uncommitted changes.                                                                                                                                             |
| **Stage**                       | Changed files | Stage the file.                                                                                                                                                                                         |
| **Discard Changes…**            | Changed files | After you confirm, restore a tracked file to its last commit (staged and unstaged changes) or move an untracked file to the Trash; you can undo it right after. A newly added file is unstaged instead. |
| **Rename…**                     | Both          | Rename it in place.                                                                                                                                                                                     |
| **Move to Trash**               | Both          | Move it to the Trash. On Linux the notice that follows has **Undo**.                                                                                                                                    |

#### Drag and drop

- Drag files or folders onto a folder in the tree to move them there.
- Drag files from Finder (or your file manager) onto a folder (or onto empty space for the top of the tree) to copy them in. Files from inside the project's folder are moved instead; files from anywhere else, a folder beside it included, are copied.

If an item with the same name is already there, Impulse asks; **Replace** moves the existing one to the Trash first.

### Changes panel

The Changes panel (⌃⇧G) is where you stage and commit. Its header has the sync state with the upstream and a menu of fetch, pull, push, tag and stash actions; under it are the branch (click it to switch) and the lines added and removed. Below are the Conflicts, Staged, Changes, Untracked and Stashes sections, and the commit message box at the bottom. The panel works from the keyboard as well. See [Git](git.md) for all of it.

### History panel

The History panel (⌃⌘H) lists the repository's commits beside whatever you're working on: filter them, and open one's diff with a click. For the commit graph and actions on commits, open the History tab (⇧⌘H). See [History](history.md#the-history-panel).

### Search panel

The Search panel (⇧⌘F) searches the folder shown in the file tree, named in its header. Type in **Search project…**; results appear as you type. Turn on **All workspaces** in the header to search every folder open in the window.

![The Search panel with the query "forecastCache": 10 results, each with its file, line number and the matching line, in forecast.ts, metrics.ts, server.ts and metrics.test.ts](images/workspaces-and-tabs-search-panel.png)

- Results are grouped under collapsible file headers showing the filename, relative folder path and match count, with compact match rows underneath and matched text highlighted.
- **Aa** turns on matching case, **ab** matches whole words, and **.\*** enables regular expressions (invalid patterns show an inline message).
- Click the sliders button to show **Include** and **Exclude** comma-separated file glob filters (such as `*.rs, src/**` and `tests/**`).
- Press **↓** from the search field to navigate results with the keyboard (**↑**/**↓** move, **←**/**→** collapse/expand file headers, **↩** opens the file/line, **Esc** returns to the search field, then clears it, then goes back to your tab).
- Hover a file header or match row and click **×** to exclude it from the current results and **Replace All** set.
- Dot files and folders and files git ignores are skipped. Files over 1 MB and binary files aren't searched for text.
- Results refresh when files in the project are created, deleted or renamed.

**Replace**, under the field, shows a **Replace with…** field for replacing across files. See [Editor](editor.md) for project-wide replace.

To jump to a file by name instead, press ⌘P (**View ▸ Go to File…**), which opens the [command palette](command-palette.md#files-no-prefix) in file mode.

## Closing tabs and undo

| To close                                         | Do this                                                |
| ------------------------------------------------ | ------------------------------------------------------ |
| The focused pane, or the tab when it isn't split | ⌘W (**File ▸ Close Tab**)                              |
| A whole tab                                      | Its close button, or **Close Tab** in its context menu |
| A workspace                                      | **Close Workspace** in its context menu                |
| The window                                       | ⇧⌘W (**File ▸ Close Window**)                          |

Before closing, Impulse asks about:

- **Unsaved files.** Closing a tab asks about each one: **Save & Close**, **Don't Save** or **Cancel**. Closing a window shows each unsaved file in turn and asks **Save**, **Don't Save** or **Cancel**. Quitting first offers **Review Changes…**, **Cancel** or **Discard Changes**.
- **Running commands.** When a terminal is still running something, a sheet lists it and asks whether to close anyway.
- **Pinned tabs.** "This tab is pinned. Close anyway?"

To skip the question about running commands, turn off **Warn before closing running commands** (`confirm_close_warnings`) in Settings ▸ General ▸ Window. Unsaved files are always asked about.

Closing a terminal ends its shell and everything running in it.

### Getting a tab back

After a tab, pane or workspace closes, a notice at the top right of the window says what closed and offers **Undo ⌘Z** (**Undo** on Linux).

![The notice "Closed forecast.ts" with an Undo ⌘Z button](images/workspaces-and-tabs-undo-close-toast.png)

- For ten seconds, ⌘Z (**Edit ▸ Undo**) or the notice's button reopens it. On Linux only the button does, since Ctrl+Z belongs to the shell. A notice's button always reopens what that notice names, even if you've closed something else since; ⌘Z starts with the most recent.
- After that, ⇧⌘T (**File ▸ Reopen Closed Tab**) reopens the most recently closed tab or pane. Press it again for the one before; each window remembers its last 20.

A reopened pane goes back into its old tab when that tab is still open. A tab goes back to its workspace while that workspace is open, even if you've closed and reopened it since; otherwise it opens in the active workspace. A file reopens at the line you were on. A terminal comes back in the same folder with a new shell; its earlier output is shown above the prompt when **Restore terminal scrollback** is on. Untitled files and the Settings, Keyboard Shortcuts and Problems tabs can't be reopened this way, and a file reopens as it is on disk, without edits you didn't save.

## Session restore

Impulse reopens everything at launch the way you left it. To start fresh instead, turn off **Restore previous session** (`restore_session`) in Settings ▸ General ▸ Startup.

What comes back:

- Every window, its size and position, and which window was in front.
- Each window's workspaces in their sidebar order (Scratch included), their names, which repositories were collapsed, and the active workspace.
- Tabs in order, pins, splits and pane sizes, and the selected tab and pane.
- Terminals in the folder they were in. With **Restore terminal scrollback** (`restore_scrollback`, on by default) their earlier output is shown again; the shells themselves are new.
- Coding agent sessions: when Claude Code, Codex, opencode, Pi, Oh My Pi or Antigravity was running in a terminal and its [hooks](agents.md) are installed, the restored terminal's input bar holds the command that resumes that session, such as `claude --resume …` or `agy --resume …`. Press ↩ to run it, or clear it.
- Editors, at the line and column you were on, and image previews.
- Review and History tabs.
- The sidebar's visibility and width.

What doesn't come back: untitled files, unsaved edits, the Settings, Keyboard Shortcuts and Problems tabs, and workspaces whose folders no longer exist. Restored folders don't ask about [workspace trust](getting-started.md#workspace-trust); untrusted ones show **Restricted** in the status bar.

The session is saved when you quit or close the last window, and within 15 seconds of a window, workspace, tab, split or file opening or closing (so a crash doesn't lose them), in `session-state.json` in Impulse's data folder (`~/Library/Application Support/impulse/` on macOS, `~/.local/share/impulse/` on Linux), with terminal output in the `scrollback` folder beside it. Files you open with Impulse while it's starting (from Finder, a file manager or the command line) open on top of the restored session.

## Multiple windows

⇧⌘N (**File ▸ New Window**) opens another window. Each window has its own workspaces, tabs, sidebar and session state, and starts in Scratch. The same folder can be open as a workspace in more than one window.

Windows share your settings, theme, trusted folders, command history and language servers. The `impulse` command in a terminal talks to the window that terminal is in. The Dock icon's badge counts the terminals that need attention across all windows. On Linux the count goes on Impulse's launcher icon, on desktops that show one (such as Ubuntu's dock).

Closing a window asks about its unsaved files and running commands. Closing the last window quits Impulse.

## Quick terminal

The quick terminal drops down from the top of the screen over any app, even one in full screen, on a global shortcut. Use it for a quick command without switching to Impulse's window.

To set it up:

1. Open Settings (⌘,) ▸ General ▸ Quick terminal.
2. Turn on **Quick terminal** (`quick_terminal_enabled`).
3. Set **Quick terminal shortcut** (`quick_terminal_shortcut`, default `` Ctrl+` ``). It must include Ctrl, Alt or Cmd, plus a letter, digit, punctuation key, Space, Tab or Return; for example `` Ctrl+` `` or `Alt+Space`.

On Linux the shortcut works under X11. Wayland doesn't let an app take a system-wide key, so there use **Toggle Quick Terminal** from the palette.

Press the shortcut to show it and again to hide it; clicking anywhere else also hides it. It opens on the screen of Impulse's active window (or the main screen when Impulse isn't in front), across the top part of the screen, and starts in the front window's current folder (else your home folder). It is a plain terminal: no input bar, so you type at the shell's own prompt.

The shell keeps running while the quick terminal is hidden, so you come back to where you were. If you exit the shell, the next press starts a new one. **Toggle Quick Terminal** in the palette shows and hides it too, even without the shortcut turned on.

## Status bar

The status bar runs along the bottom of the window and follows what's in front: a terminal, an agent, an editor or another tab. Items appear only when they have something to show, and most can be clicked. The branch and its changes are in the titlebar.

![The status bar under a terminal: the shell and its state, the folder and a port on the left; Split, History and Start Agent on the right](images/workspaces-and-tabs-status-bar.png)

Whatever is in front, it can show:

| Item                     | Shows                                                                                                        | Click to                                                                     |
| ------------------------ | ------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------- |
| **Restricted**           | The active folder workspace isn't trusted.                                                                   | Trust it. See [Getting started](getting-started.md#workspace-trust).         |
| Problems                 | Errors and warnings from language servers.                                                                   | Open the Problems tab (⌃⌘M). See [Editor](editor.md).                        |
| Ports                    | Up to three ports that programs in the workspace's terminals listen on, such as `:3000`, then `+N` for more. | Open `http://localhost:<port>` in your browser. Hover `+N` to list the rest. |
| Language server progress | Work a language server reports, such as indexing, with a percentage.                                         |                                                                              |
| Staged and unstaged      | Such as `2 staged · 3 unstaged`, with the Changes panel, Review or a diff showing.                           |                                                                              |
| **Update X.Y.Z**         | A newer Impulse release exists.                                                                              | Open the release page.                                                       |

### In a terminal

| Item            | Shows                                         | Click to                                                                                                                                                                                                   |
| --------------- | --------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Shell           | The shell and its state, such as `zsh · ready` or `zsh · running`. |                                                                                                                                                                                       |
| Folder          | The terminal's current folder.                | Copy its path.                                                                                                                                                                                             |
| **Split**       |                                               | Open a terminal to the right (⌘D).                                                                                                                                                                         |
| **History**     |                                               | Search the [command history](command-palette.md#command-history-h).                                                                                                                                        |
| **Start Agent** |                                               | Choose one of the coding agents installed on your `PATH`. It starts in this terminal, or in a new tab when a command is running here. The menu also has **New Agent Task…** and **Agent Hooks…**. |

While a coding agent runs in the terminal, the bar shows the agent instead: its name and state, its folder, and **Compose**, **Review Turn**, **Turns** and **Subagents**. See [Agent controls in the status bar](agents.md#agent-controls-in-the-status-bar).

### In an editor

| Item           | Shows                                               | Click to                                                                 |
| -------------- | --------------------------------------------------- | ------------------------------------------------------------------------ |
| `Ln 12, Col 4` | The cursor position.                                | Go to a line (⌘G).                                                       |
| Indentation    | Such as `Spaces: 4` or `Tab Size: 4`.               | Switch spaces/tabs, change tab width, or convert the file's indentation. |
| Line ending    | `LF` or `CRLF`.                                     | Switch the file's line ending sequence.                                  |
| Encoding       | `UTF-8`.                                            |                                                                          |
| Language       | The file's language.                                | Override the syntax highlighting language mode for the session.          |
| **Preview**    | The file can be previewed (Markdown, SVG).          | Show or hide the preview (⇧⌘M).                                          |

With [Agent Activity](agents.md#agent-activity) in front, the bar counts the agents that are waiting, finished and working, and the apps that are running.

## Related

- [Getting started](getting-started.md)
- [Command palette](command-palette.md)
- [Tasks](tasks.md)
- [Terminal](terminal.md)
- [Git](git.md)
- [Editor](editor.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
