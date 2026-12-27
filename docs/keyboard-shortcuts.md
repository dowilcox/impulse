# Keyboard shortcuts

This page lists every keyboard shortcut in Impulse: the commands in the menus, and the keys that work inside a particular panel or field, such as the terminal's input bar, the Changes panel and Review. Shortcuts with an ID in the last column can be changed in the Keyboard Shortcuts tab; see [Customize keyboard shortcuts](settings-and-themes.md#customize-keyboard-shortcuts).

## How to read this page

Shortcuts are written the way macOS menus show them: ⌃ Control, ⌥ Option, ⇧ Shift, ⌘ Command, then the key. ↩ is Return, ⇥ is Tab, ⌫ is Delete, ⌦ is Forward Delete, and Esc is Escape.

- **ID** is the command's id in the Keyboard Shortcuts tab and in `keybinding_overrides` in `settings.json`. A dash means the shortcut is fixed.
- "Unbound" means the command has no shortcut by default, but you can give it one.
- The shortcuts here are the defaults. If you've changed one, the menus and the command palette show your version.

You don't need to memorize this page. Every command in the command palette (⇧⌘P) shows its current shortcut on the right, and so do the menus.

![The command palette listing commands with their shortcuts on the right](images/keyboard-shortcuts-palette.png)

### On Linux

On Linux, the menus and the palette write shortcuts out, such as Ctrl+Shift+P. The menus open from the menu button at the left of the titlebar; the **Impulse** menu's items are in **File** (**Settings…**, **Keyboard Shortcuts…** and **Quit Impulse**) and **Help** (**About Impulse**).

The defaults are the Mac's with ⌘ as Ctrl, and ⌥ is Alt. Keys this page gives with ⌘ inside a panel (such as ⌘↩ to commit, ⌘↑ to select blocks and ⌘-click on a link) use Ctrl too. These commands have other defaults, so they don't take keys a shell, the desktop or an input method needs:

| Command                                 | Mac      | Linux                                               |
| --------------------------------------- | -------- | --------------------------------------------------- |
| Copy, Paste                             | ⌘C, ⌘V   | Ctrl+Shift+C, Ctrl+Shift+V                          |
| Toggle Sidebar                          | ⌘B       | Ctrl+Shift+B                                        |
| Toggle Full Screen                      | ⌃⌘F      | F11                                                 |
| Split Right, Split Down                 | ⌘D, ⇧⌘D  | Ctrl+Shift+D, Ctrl+Alt+Shift+D                      |
| Focus Pane Left, Right, Above and Below | ⌥⌘ arrow | Unbound (the desktop uses Ctrl+Alt with the arrows) |
| Grow Pane Left, Right, Up and Down      | ⌃⌘ arrow | Unbound                                             |
| Even Out Panes                          | ⌃⌘=      | Ctrl+Alt+=                                          |
| Compose Message to Agent                | ⌘I       | Ctrl+Alt+I                                          |
| Agent Activity                          | ⇧⌘A      | Ctrl+Alt+A                                          |
| Next Agent Needing You                  | ⇧⌘U      | Ctrl+Alt+U (Ctrl+Shift+U is the input method's)     |
| Switch Workspace…                       | ⌃⌘O      | Ctrl+Alt+O                                          |
| Scratch Workspace                       | ⌃⌘N      | Ctrl+Alt+Shift+N (Ctrl+Alt+N is New Task)           |
| Switch Branch…                          | ⌃⌘B      | Ctrl+Alt+B                                          |
| Show History of This File               | ⌃⇧⌘H     | Ctrl+Alt+Shift+H                                    |
| Show Problems                           | ⌃⌘M      | Ctrl+Alt+M                                          |
| Run Project Action…                     | ⌃⌘R      | Ctrl+Alt+R                                          |
| Go to Symbol in Project…                | ⌥⌘O      | Ctrl+Alt+Shift+O                                    |
| Show Changes                            | ⌃⇧G      | Ctrl+Alt+Shift+G (Ctrl+Shift+G is Review Changes)   |
| Show History                            | ⌃⌘H      | Ctrl+Alt+H                                          |
| Show Workspaces                         | ⌃⌘W      | Ctrl+Alt+W                                          |
| Sidebar Panels 1 … 6                    | ⌥⌘1 … ⌥⌘6 | Ctrl+1 … Ctrl+6                                    |
| Tab 1 … Tab 9                           | ⌘1 … ⌘9  | Alt+1 … Alt+9                                       |
| Quit Impulse                            | ⌘Q       | Ctrl+Shift+Q                                        |
| Close Window                            | ⇧⌘W      | Alt+F4                                              |
| Open…, Impulse Help                     | ⌘O, ⌘?   | None                                                |

In a terminal, Ctrl and a letter go to the shell (Ctrl+C, Ctrl+D, Ctrl+R and the rest). A command whose shortcut is Ctrl and a letter is reached there with Shift added, when that's free: Close Tab is Ctrl+W elsewhere and Ctrl+Shift+W in a terminal. Find and New Tab take Ctrl+Shift+F and Ctrl+Shift+T in a terminal, which are Find in Project and Reopen Closed Tab everywhere else. Undo after closing a tab is the **Undo** button in the notice; Ctrl+Z doesn't bring it back.

In the editor, Ctrl+Shift+↩ inserts a line above (not Zoom Pane), and the editor keeps the keys of terminal-only commands, as on the Mac: Ctrl+Shift+K deletes the line and Ctrl+Shift+Space shows parameter hints. The Mac's Hide, Minimize and Paste and Match Style items aren't in the Linux menus.

## General

| Shortcut | Command                                                 | Menu    | ID                                                                                                |
| -------- | ------------------------------------------------------- | ------- | ------------------------------------------------------------------------------------------------- |
| ⌘,       | Settings…                                               | Impulse | `open_settings`                                                                                   |
| ⌥⌘,      | Keyboard Shortcuts…                                     | Impulse | `open_keybindings`                                                                                |
| ⇧⌘P      | Command Palette                                         | View    | `command_palette`                                                                                 |
| ⌘P       | Go to File… (the palette's file mode)                   | View    | `quick_open`                                                                                      |
| ⌘B       | Toggle Sidebar                                          | View    | `toggle_sidebar`                                                                                  |
| ⇧⌘N      | New Window                                              | File    | `new_window`                                                                                      |
| ⌃⌘F      | Toggle Full Screen                                      | View    | `fullscreen`                                                                                      |
| ⌘=       | Increase Font Size (editor and terminal, one point)     | View    | `font_increase`                                                                                   |
| ⌘-       | Decrease Font Size (editor and terminal, one point)     | View    | `font_decrease`                                                                                   |
| ⌘0       | Reset Font Size (editor and terminal back to 14 points) | View    | `font_reset`                                                                                      |
| `` ⌃` `` | Show or hide the quick terminal, from any app           | —       | Set in **Settings › General › Quick terminal shortcut**; works only when **Quick terminal** is on |

## Workspaces, tabs and tasks

| Shortcut | Command                                                              | Menu        | ID                     |
| -------- | -------------------------------------------------------------------- | ----------- | ---------------------- |
| ⌘T       | New Tab (a terminal)                                                 | File        | `new_tab`              |
| ⌘W       | Close Tab: closes the focused pane, or the tab if it has only one    | File        | `close_tab`            |
| ⇧⌘T      | Reopen Closed Tab                                                    | File        | `reopen_tab`           |
| ⌘Z       | Right after closing a tab or pane (within 10 seconds): bring it back | Edit › Undo | —                      |
| ⌃⇥       | Show Next Tab (in the current workspace)                             | Window      | `next_tab`             |
| ⌃⇧⇥      | Show Previous Tab (in the current workspace)                         | Window      | `prev_tab`             |
| ⌘1 … ⌘9  | Tab 1 … Tab 9: the first to ninth tab of the current workspace       | Window      | —                      |
| ⌃⌘O      | Switch Workspace… (the palette in `w:` mode)                         | File        | `switch_workspace`     |
| ⌃⌘N      | Scratch Workspace: go to Scratch, adding it back if it was closed    | File        | `scratch_workspace`    |
| ⌘O       | Open…: a file in an editor tab, or a folder as a workspace           | File        | —                      |
| ⌥⌘N      | New Task…                                                            | File        | `new_task`             |
| Unbound  | New Task from Branch… (the palette in `task:` mode)                  | File        | `new_task_from_branch` |
| Unbound  | Finish Task…                                                         | File        | `finish_task`          |
| Unbound  | Project Setup…                                                       | File        | `project_setup`        |
| ⌃⌘R      | Run Project Action… (the palette in `a:` mode)                       | View        | `project_actions`      |

The palette commands **Switch Tab…** (`t:` mode), **Open Folder as Workspace…**, **Rename Workspace…**, **Close Workspace**, **Clear Recent Workspaces** and **Archive Task…** have no shortcut. To reorder workspaces, drag them in the sidebar, or use **Move Up** and **Move Down** in a workspace's context menu. See [Workspaces and tabs](workspaces-and-tabs.md) and [Tasks](tasks.md).

## Panes

All of these are in **View › Panes**.

| Shortcut | Command                                      | ID                  |
| -------- | -------------------------------------------- | ------------------- |
| ⌘D       | Split Right                                  | `split_right`       |
| ⇧⌘D      | Split Down                                   | `split_down`        |
| ⌥⌘←      | Focus Pane Left                              | `focus_pane_left`   |
| ⌥⌘→      | Focus Pane Right                             | `focus_pane_right`  |
| ⌥⌘↑      | Focus Pane Above                             | `focus_pane_up`     |
| ⌥⌘↓      | Focus Pane Below                             | `focus_pane_down`   |
| Unbound  | Next Pane                                    | `next_pane`         |
| Unbound  | Previous Pane                                | `prev_pane`         |
| ⌃⌘←      | Grow Pane Left                               | `resize_pane_left`  |
| ⌃⌘→      | Grow Pane Right                              | `resize_pane_right` |
| ⌃⌘↑      | Grow Pane Up                                 | `resize_pane_up`    |
| ⌃⌘↓      | Grow Pane Down                               | `resize_pane_down`  |
| ⌃⌘=      | Even Out Panes                               | `equalize_panes`    |
| ⇧⌘↩      | Zoom Pane (press again to restore the split) | `zoom_pane`         |
| Unbound  | Move Pane to New Tab                         | `move_pane_to_tab`  |

## Sidebar panels

Each panel in the [Activity Rail](workspaces-and-tabs.md#the-activity-rail) has a shortcut by its position, which is fixed, and one of its own, which you can change.

| Position (Mac) | Position (Linux) | Shortcut | Command         | Menu                                | ID                |
| -------------- | ---------------- | -------- | --------------- | ----------------------------------- | ----------------- |
| ⌥⌘1            | Ctrl+1           | ⌃⌘W      | Show Workspaces | View                                | `show_workspaces` |
| ⌥⌘2            | Ctrl+2           | ⇧⌘E      | Show Files      | View                                | `show_files`      |
| ⌥⌘3            | Ctrl+3           | ⌃⇧G      | Show Changes    | Git                                 | `show_changes`    |
| ⌥⌘4            | Ctrl+4           | ⌃⌘H      | Show History    | View                                | `show_history`    |
| ⌥⌘5            | Ctrl+5           | ⇧⌘F      | Find in Project | View                                | `project_search`  |
| ⌥⌘6            | Ctrl+6           | ⇧⌘A      | Agent Activity  | View › Sidebar Panels               | `agent_activity`  |

The shortcuts by position are all in **View › Sidebar Panels**, and work while a terminal has the keyboard too. A shortcut opens the sidebar on its panel and gives it the keyboard (the Workspaces panel leaves it in your tab). Press it again while the panel has the keyboard to go back to the tab you were working in. For Agent Activity, press it again to close the view.

### History panel

When the History panel has the keyboard (press ⌃⌘H):

| Keys           | Action                                                             |
| -------------- | ------------------------------------------------------------------ |
| ↑ / ↓ or K / J | Select the previous / next commit                                  |
| ↓              | In the filter field, move to the commits                           |
| ↩              | Open the selected commit's diff in Review                          |
| ⌘↩             | Open the selected commit in the History tab                        |
| Esc            | Clear the filter (in the filter field), or return to your tab      |

## Command palette

Keys while the palette is open:

| Keys    | Action                           |
| ------- | -------------------------------- |
| ↑ / ↓   | Move the selection               |
| ⌃N / ⌃P | Move the selection down / up     |
| ↩       | Run the command or open the item |
| Esc     | Close the palette                |

What you type at the start of the query picks the mode, for example `>` for commands, `:` for a line number, `%` for text in the project or `set:` for a setting. Type `?` to list them all. See [Command palette](command-palette.md).

## Terminal

### Commands

| Shortcut         | Command                                                                                                                                          | Menu                  | ID                        |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------- | ------------------------- |
| ⌘C               | Copy                                                                                                                                             | Edit                  | `copy`                    |
| ⌘V               | Paste                                                                                                                                            | Edit                  | `paste`                   |
| ⌘F               | Find…: in a terminal, opens the find bar                                                                                                         | Edit                  | `find`                    |
| ⇧⌘Space          | Show Hints                                                                                                                                       | View › Command Blocks | `terminal_hints`          |
| ⌘↑ in a terminal | Select Blocks: selects the most recent command block                                                                                             | View › Command Blocks | `select_blocks`           |
| Unbound          | Previous Block                                                                                                                                   | View › Command Blocks | `previous_block`          |
| Unbound          | Next Block                                                                                                                                       | View › Command Blocks | `next_block`              |
| Unbound          | Last Failed Block                                                                                                                                | View › Command Blocks | `last_failed_block`       |
| ⇧⌘K              | Bookmark Block                                                                                                                                   | View › Command Blocks | `toggle_block_bookmark`   |
| Unbound          | Previous Bookmark                                                                                                                                | View › Command Blocks | `previous_block_bookmark` |
| Unbound          | Next Bookmark                                                                                                                                    | View › Command Blocks | `next_block_bookmark`     |
| ⌘A               | Select All: selects the visible screen when the terminal output has the keyboard                                                                 | Edit                  | —                         |
| ⌘-click          | Open a link or file path under the pointer (when **Clickable links** is on); on a command block, add it to or remove it from the block selection | —                     | —                         |

⌘↑ selects blocks from the input bar or the terminal output, except while a full-screen program owns the terminal. It's fixed; the menu's **Select Blocks** has no shortcut until you give it one.

See [Terminal](terminal.md) for command blocks, hints and find.

### Input bar

The input bar is where you type commands below the terminal output.

| Keys                     | Action                                                                                                                            |
| ------------------------ | --------------------------------------------------------------------------------------------------------------------------------- |
| ↩                        | Run the command (or, with the completion list open, accept the highlighted item)                                                  |
| ⇧↩ or ⌥↩                 | Insert a new line                                                                                                                 |
| ↑ on the first line      | The previous command from history (with the completion list open, move up in it)                                                  |
| ↓ on the last line       | The next command from history, then back to what you were typing (with the completion list open, move down in it)                 |
| ⇥                        | Complete: opens the completion list when there are several candidates, inserts a single candidate, or accepts the gray suggestion |
| → at the end of the text | Accept the gray suggestion                                                                                                        |
| ⌥→ at the end of text    | Accept the next word of the gray suggestion                                                                                       |
| ⌃R                       | Search command history (the palette in `h:` mode)                                                                                 |
| ⌃C                       | Interrupt the running command                                                                                                     |
| ⌘↑                       | Select the most recent command block                                                                                              |
| Esc                      | Close the completion list; with no list open, move the keyboard to the terminal output                                            |

### Completion list

| Keys  | Action                                                               |
| ----- | -------------------------------------------------------------------- |
| ↑ / ↓ | Move the highlight (wraps around)                                    |
| ⇥     | Accept the highlighted item; for a folder, keep completing inside it |
| ↩     | Accept the highlighted item and close the list                       |
| Esc   | Close the list                                                       |

### Password prompts

When a program asks for a password, the input bar hides what you type.

| Keys | Action                                   |
| ---- | ---------------------------------------- |
| ↩    | Send the password                        |
| ⌃C   | Interrupt the program                    |
| Esc  | Move the keyboard to the terminal output |

### Selected command blocks

After ⌘↑ (or **View › Command Blocks › Select Blocks**):

| Keys          | Action                                                                             |
| ------------- | ---------------------------------------------------------------------------------- |
| ↑ / ↓         | Select the previous / next block; ↓ past the newest block returns to the input bar |
| ⇧↑ / ⇧↓       | Extend the selection                                                               |
| ⌘↑            | Select the previous block                                                          |
| ⌘C            | Copy the selected blocks (each command and its output)                             |
| ⇧⌘A           | Send the selected blocks to an agent                                               |
| ⇧⌘K           | Bookmark the selected blocks                                                       |
| Esc           | Return to the input bar                                                            |
| Any other key | Leave the selection; what you type goes to the input bar                           |

### Hints mode

After ⇧⌘Space, letters appear over the URLs, file paths, commit SHAs and ports on screen.

| Keys                   | Action                             |
| ---------------------- | ---------------------------------- |
| The letters of a label | Open that item                     |
| ⇧ and the letters      | Copy the item                      |
| ⌥ and the letters      | Insert the item into the input bar |
| ⌫                      | Remove the last letter you typed   |
| Esc                    | Leave hints mode                   |

### Find in the terminal

| Keys | Action             |
| ---- | ------------------ |
| ↩    | Next match         |
| ⇧↩   | Previous match     |
| Esc  | Close the find bar |

## Editor

| Shortcut | Command                                                                                                               | Menu | ID                        |
| -------- | --------------------------------------------------------------------------------------------------------------------- | ---- | ------------------------- |
| ⌘N       | New File                                                                                                              | File | `new_file`                |
| ⌘S       | Save                                                                                                                  | File | `save`                    |
| ⌘F       | Find…: opens the editor's find bar                                                                                    | Edit | `find`                    |
| ⌘G       | Go to Line… (the palette in `:` mode)                                                                                 | Edit | `go_to_line`              |
| ⇧⌘O      | Go to Symbol in File… (the palette in `@` mode)                                                                       | View | `go_to_symbol`            |
| ⌥⌘O      | Go to Symbol in Project… (the palette in `#` mode)                                                                    | View | `go_to_project_symbol`    |
| ⇧⌘M      | Toggle Markdown Preview (Markdown and SVG files)                                                                      | View | `toggle_markdown_preview` |
| ⌃⌘M      | Show Problems                                                                                                         | View | `show_problems`           |
| ⌥⌘G      | Toggle Diff View                                                                                                      | Git  | `diff_view`               |
| Hold ⌃⌥  | Show or hide inlay hints, when **Settings › Editor › Inlay hints** is "While holding ⌃⌥" or "Hidden while holding ⌃⌥" | —    | —                         |

The editor's own keys are the ones VS Code's editor uses, and they work in it too. Its editing keys stay the editor's while you edit, whatever you bind to them: ⌘D adds the next occurrence, ⌥⌘↑ and ⌥⌘↓ add a cursor above or below, and ⇧⌘↩ inserts a line above (instead of Split Right, Focus Pane Above and Below, and Zoom Pane). Where else Impulse uses the same keys as VS Code's editor, Impulse's command runs, so ⌘G, ⇧⌘G and ⇧⌘O do what this page lists while you edit (VS Code binds them to find next and previous and quick outline). The editor keeps ⌘F, ⌘S, ⌘C and ⌘V, which do the same thing either way, and the keys of terminal-only commands: ⌘I shows suggestions, ⇧⌘K deletes the line and ⇧⌘Space shows parameter hints. Removing or changing an Impulse shortcut gives its keys back to the editor. With **Vim keybindings** on, the editor also has Vim's modes and keys. See [Editor](editor.md).

## Git

### Commands

| Shortcut | Command                    | Menu | ID                    |
| -------- | -------------------------- | ---- | --------------------- |
| ⌃⇧G      | Show Changes               | Git  | `show_changes`        |
| ⇧⌘G      | Review Changes             | Git  | `review_changes`      |
| ⇧⌘H      | Show Git History           | Git  | `git_history`         |
| ⌃⇧⌘H     | Show History of This File  | Git  | `file_history`        |
| ⌥⌘G      | Toggle Diff View           | Git  | `diff_view`           |
| ⌃⌘B      | Switch Branch…             | Git  | `switch_branch`       |
| Unbound  | Manage Branches…           | Git  | `manage_branches`     |
| Unbound  | Fetch                      | Git  | `git_fetch`           |
| Unbound  | Pull                       | Git  | `git_pull`            |
| Unbound  | Push                       | Git  | `git_push`            |
| Unbound  | Create Tag…                | Git  | `git_create_tag`      |
| Unbound  | Fetch All Remotes          | Git  | `git_fetch_all`       |
| Unbound  | Pull (Rebase)              | Git  | `git_pull_rebase`     |
| Unbound  | Force Push (With Lease)…   | Git  | `git_force_push`      |
| Unbound  | Push All Tags              | Git  | `git_push_tags`       |
| Unbound  | Stash All Changes          | Git  | `git_stash`           |
| Unbound  | Pop Latest Stash           | Git  | `git_pop_stash`       |
| Unbound  | Undo Last Commit           | Git  | `git_undo_commit`     |
| Unbound  | Open Repository in Browser | Git  | `git_open_remote`     |
| Unbound  | Copy Remote URL            | Git  | `git_copy_remote_url` |

Every Git menu command can be given a shortcut in the Keyboard Shortcuts tab. See [Git](git.md).

### Changes panel

When the Changes panel has the keyboard (press ⌃⇧G or click a file):

| Keys   | Action                                                                                         |
| ------ | ---------------------------------------------------------------------------------------------- |
| ↑ / ↓  | Select the previous / next file                                                                |
| Space  | Stage the selected file, or unstage it if it's staged; for a conflicted file, mark it resolved |
| ↩      | Open the file's changes in Review                                                              |
| ⌘↩     | Open the file in an editor tab                                                                 |
| ⌥↩     | Open the file in the editor's diff view (unstaged and untracked files)                         |
| ⌫ or ⌦ | Discard the file's changes (asks first, and you can undo it)                                   |
| Esc    | Return to the terminal                                                                         |

### Commit message

In the message box under the Changes panel:

| Keys                  | Action                                                                    |
| --------------------- | ------------------------------------------------------------------------- |
| ⌘↩                    | Commit. When **Settings › Git › Commit and push** is on, commit and push. |
| ⇧⌘↩                   | Commit and push. When **Commit and push** is on, only commit.             |
| ↑ in an empty message | Recall your earlier commit messages; ↓ moves forward again                |

## Review and History

### Review

When the Review diff has the keyboard:

| Keys       | Action                                                                                                  |
| ---------- | ------------------------------------------------------------------------------------------------------- |
| j / k      | Next / previous hunk                                                                                    |
| n / p      | Next / previous file                                                                                    |
| ⇧N         | Next file you haven't marked as viewed                                                                  |
| s or ⌘Y    | Stage the focused hunk, or the lines you selected in it                                                 |
| u or ⇧⌘Y   | Unstage the focused hunk, or the selected lines                                                         |
| x or ⌥⌘Z   | Revert the focused hunk, or the selected lines, in the working tree (an Undo button appears afterwards) |
| v          | Mark the file as viewed, or not viewed                                                                  |
| c          | Comment on the focused hunk                                                                             |
| o          | Open the file in an editor tab at the focused hunk                                                      |
| ↩ or Space | Expand or collapse the file                                                                             |
| Esc        | Clear the line selection                                                                                |
| t or /     | Move to the file filter (when the file list is showing beside the diff)                                 |
| ⌘C         | Copy the selected lines                                                                                 |

Staging (s) and reverting (x) work when you're reviewing unstaged changes, and unstaging (u) when you're reviewing staged changes; in other scopes these keys do nothing. See [Review](review.md).

### Comments

While writing or editing a review comment:

| Keys | Action           |
| ---- | ---------------- |
| ⌘↩   | Save the comment |
| Esc  | Cancel           |

### History tab

| Keys  | Action                            |
| ----- | --------------------------------- |
| ↑ / ↓ | Select the previous / next commit |

See [History](history.md).

## Agents

### Commands

| Shortcut | Command                  | Menu | ID                  |
| -------- | ------------------------ | ---- | ------------------- |
| ⌘I       | Compose Message to Agent | File | `agent_composer`    |
| ⇧⌘A      | Agent Activity           | View › Sidebar Panels | `agent_activity`    |
| ⇧⌘U      | Next Agent Needing You   | File | `next_agent`        |
| Unbound  | Review Next Agent Request | —   | `review_next_agent_request` |
| ⇧⌘I      | Review Last Agent Turn   | File | `review_agent_turn` |

The palette command **Send Selection to Agent** has no shortcut. In the terminal, ⇧⌘A sends selected command blocks to an agent (see [Selected command blocks](#selected-command-blocks)).

### Agents menu and Agent Activity

| Key                    | Action                                                                      |
| ---------------------- | --------------------------------------------------------------------------- |
| ↑ / ↓ or K / J         | Move the selection                                                          |
| → or L, Space          | Open a collapsed section, or go into the detail                             |
| ← or H                 | Leave the detail, or collapse the section                                   |
| Return                 | Go to the agent's terminal, or review the request                           |
| A                      | The row's main action: answer, approve, send, land, insert the held message |
| D                      | Decline the request                                                         |
| R, M, F                | Review the agent's last turn, message it, finish its task                   |
| O, P, W                | Show shared files, show problems, open the subagent's worktree              |
| G                      | Go to the other end of a wait or a message                                  |
| Y                      | Copy the subagent's report or the message                                   |
| S                      | All repositories, or only this one (Agents menu only)                       |
| X, Z                   | Clear finished messages, show cleared ones (Agent Activity only)            |
| Esc                    | Leave the detail, then close                                                |

See [Agent Activity](agents.md#agent-activity).

### Composer

In the composer (⌘I):

| Keys                   | Action                                                                                           |
| ---------------------- | ------------------------------------------------------------------------------------------------ |
| ↩                      | Insert a new line                                                                                |
| ⌘↩                     | Send: paste the message into the agent and press Return                                          |
| ⌥⌘↩                    | Paste the message into the agent without sending it                                              |
| @                      | Mention a file. While the list of files is showing: ↑ / ↓ choose, ⇥ inserts, Esc closes the list |
| ↑ in an empty composer | Recall messages you sent earlier; ↓ moves forward again                                          |
| ⌃C                     | Interrupt the agent                                                                              |
| Esc                    | Close the composer                                                                               |

See [Agents](agents.md).

## Other panels and fields

### File tree

When the Files panel has the keyboard (press ⇧⌘E):

| Keys  | Action                                                                    |
| ----- | ------------------------------------------------------------------------- |
| ↑ / ↓ | Select the previous / next item                                           |
| →     | Expand the selected folder; on an expanded folder, move to its first item |
| ←     | Collapse the selected folder, or move to the parent folder                |
| ↩     | Open the selected file, or expand or collapse the selected folder         |
| Esc   | In the filter field: clear the filter, then return to your tab            |

### Find in Project

| Keys                         | Action                                                       |
| ---------------------------- | ------------------------------------------------------------ |
| ↩ in the search field        | Search now                                                   |
| ↓ in the search field        | Move to the results                                          |
| ↑ / ↓ in the results         | Move the selection                                           |
| → / ← in the results         | Expand / collapse a file's matches                           |
| ↩ in the results             | Open the match, or expand or collapse the file               |
| Esc                          | Return to the search field, clear it, then return to your tab |
| ↩ in the Replace field       | Replace All (asks first)                                     |

### Settings and Keyboard Shortcuts tabs

| Keys         | Where                                   | Action                             |
| ------------ | --------------------------------------- | ---------------------------------- |
| Esc          | Settings search field                   | Clear the search                   |
| Any shortcut | Keyboard Shortcuts tab, while recording | Becomes the command's new shortcut |
| ⌫            | Keyboard Shortcuts tab, while recording | Remove the command's shortcut      |
| Esc          | Keyboard Shortcuts tab, while recording | Cancel                             |

### Sheets and dialogs

In sheets such as **New Task…** and in confirmation dialogs, ↩ presses the default (highlighted) button and Esc cancels.

## Standard macOS shortcuts

These work as in other Mac apps and can't be changed in Impulse. On Linux, Undo is Ctrl+Z, Redo Ctrl+Shift+Z, Cut Ctrl+X, Select All Ctrl+A, Quit Ctrl+Shift+Q and Close Window Alt+F4 (see [On Linux](#on-linux)).

| Shortcut | Command                                 | Menu    |
| -------- | --------------------------------------- | ------- |
| ⌘H       | Hide Impulse                            | Impulse |
| ⌥⌘H      | Hide Others                             | Impulse |
| ⌘Q       | Quit Impulse                            | Impulse |
| ⇧⌘W      | Close Window                            | File    |
| ⌘M       | Minimize                                | Window  |
| ⌘Z       | Undo                                    | Edit    |
| ⇧⌘Z      | Redo                                    | Edit    |
| ⌘X       | Cut                                     | Edit    |
| ⌥⇧⌘V     | Paste and Match Style                   | Edit    |
| ⌘A       | Select All                              | Edit    |
| ⌘?       | Impulse Help (the user guide on GitHub) | Help    |

## Related

- [Settings and themes](settings-and-themes.md), including customizing shortcuts
- [Command palette](command-palette.md)
- [Terminal](terminal.md)
- [Git](git.md)
- [Review](review.md)
- [Agents](agents.md)
- [Accessibility](accessibility.md)
