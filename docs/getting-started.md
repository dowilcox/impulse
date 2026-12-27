# Getting started

Impulse is a terminal with an editor, git tools and coding-agent support built around it. This page covers installing it, what you see the first time it opens, how to open a project, and how workspace trust decides what Impulse may run on its own.

## Install

Impulse runs on macOS and Linux.

### macOS

1. Download `Impulse-X.Y.Z.dmg` from [GitHub Releases](https://github.com/dowilcox/impulse/releases).
2. Open the disk image and drag **Impulse.app** to your **Applications** folder.
3. Open Impulse from Applications, Launchpad or Spotlight.

Impulse needs macOS 26 (Tahoe) or later on an Apple silicon Mac.

### Linux

Each release also has Linux packages for x86_64 and arm64 (`aarch64`). They need glibc 2.35 or later: Ubuntu 22.04, Debian 12, Fedora 36 or newer, or a current Arch.

- **Debian and Ubuntu:** download `impulse_X.Y.Z_amd64.deb` (or `_arm64.deb`) and install it with `sudo apt install ./impulse_X.Y.Z_amd64.deb`. Impulse appears among your applications; `impulse-app` starts it from a terminal.
- **Arch and its derivatives (x86_64):** download `impulse-X.Y.Z-1-x86_64.pkg.tar.zst` and install it with `sudo pacman -U impulse-X.Y.Z-1-x86_64.pkg.tar.zst`.
- **Other distributions:** download `impulse-X.Y.Z-linux-x86_64.tar.gz` (or `-aarch64`), unpack it anywhere and run `bin/impulse-app` inside it. Keep `bin/` and `share/` together: Impulse reads its icons and fonts from `share/impulse/` beside it.

Impulse draws with Vulkan, so it needs a Vulkan driver (Mesa's `mesa-vulkan-drivers` on most systems), and runs on Wayland or X11. `SHA256SUMS` on the release page lists every file's checksum.

### Updates

At launch Impulse asks GitHub whether a newer release exists. When one does, an **Update X.Y.Z** item appears at the right of the status bar; click it to open the release page, then install the new disk image or Linux package the same way. To stop the check, turn off **Check for updates on launch** (`check_for_updates`) in Settings ▸ General ▸ Startup.

### Language servers

Code intelligence in the editor comes from language servers, which Impulse starts for you in [trusted folders](#workspace-trust).

- Rust, Python and C/C++ use the `rust-analyzer`, `pyright` and `clangd` on your `PATH`.
- For TypeScript/JavaScript, PHP, HTML, CSS, JSON, Tailwind, Vue, Svelte, GraphQL, YAML, Dockerfile and Bash, run **Install Web LSP Servers** from the [command palette](command-palette.md) (⇧⌘P), or click **Install All** in Settings ▸ Language Servers. This needs Node.js and npm.

See [Editor](editor.md) for what the language servers do.

## First launch

The first time Impulse opens you get one window with one terminal tab. It belongs to the **Scratch** workspace, a place for terminals that aren't tied to a project, and it starts in your home folder (or in the folder set as **Scratch folder**, `scratch_directory`, in Settings ▸ General ▸ Workspaces).

There is nothing to configure before you start typing:

- Shell integration for zsh, bash and fish loads automatically in Impulse terminals. It is what gives you [command blocks](terminal.md) and lets Impulse follow each terminal's current folder.
- The fonts the editor and terminal use (JetBrains Mono and Inter) come with Impulse; nothing is installed on your system.
- The sidebar is open on your workspaces, with the Activity Rail at its left edge for the file tree, git, search and your agents. Press ⌘B, or click the sidebar button at the left of the titlebar, to hide or show it.
- Session restore is on: when you quit and open Impulse again, your windows, workspaces, tabs and splits come back. To start fresh each time, turn off **Restore previous session** (`restore_session`) in Settings ▸ General ▸ Startup. See [Session restore](workspaces-and-tabs.md#session-restore).

A few things are off until you turn them on:

| Setting                                                    | Where                                | What it does                                                                                                               |
| ---------------------------------------------------------- | ------------------------------------ | -------------------------------------------------------------------------------------------------------------------------- |
| **Quick terminal** (`quick_terminal_enabled`)              | Settings ▸ General ▸ Quick terminal  | A terminal that drops down over any app on a global shortcut. See [Quick terminal](workspaces-and-tabs.md#quick-terminal). |
| **Use Impulse as $EDITOR** (`terminal_editor_integration`) | Settings ▸ Terminal ▸ Blocks & input | `git commit` and other tools open files in an Impulse tab. See [Command-line tool](cli.md).                                |

Settings open as a tab with ⌘, (**Impulse ▸ Settings…**; on Linux, **File ▸ Settings…**). Every setting is described in [Settings and themes](settings-and-themes.md).

## A tour of the window

![An Impulse window with the trailhead workspace open: the titlebar with the workspace name, branch, tabs and command palette field; the Activity Rail with a sidebar panel beside it; a terminal of command blocks with the input bar below it; and the status bar](images/getting-started-window-tour.png)

From top to bottom, left to right:

### Titlebar

- **Sidebar button** shows and hides the sidebar (⌘B).
- **Workspace name and branch.** The name of the active workspace (`trailhead`) is followed by its git branch (`feature/forecast-cache`) and, when your branch is ahead of or behind its upstream, counts such as `↑2 ↓1`. A port your dev server listens on, such as `:3000`, is beside them; click it to open it in your browser. Click the name to switch workspaces (⌃⌘O) and the branch to switch branches (⌃⌘B); both open the [command palette](command-palette.md).
- **Tabs.** The active workspace's tabs, with a **+** button for a new terminal tab (⌘T). To list them in the sidebar instead, turn on **List tabs in the sidebar** (`sidebar_tabs`) in Settings ▸ General ▸ Sidebar. See [Tabs](workspaces-and-tabs.md#tabs).
- **Agents pill.** Counts the coding agents in the window that are waiting for you, working or finished, such as `1 waiting · 2 working`; click it for [the list](agents.md#the-agents-menu). It's hidden while there's nothing to count.
- **Search or run a command.** Opens the [command palette](command-palette.md) (⇧⌘P). In a narrow window it's only its icon.
- **Changes pill.** When the repository has uncommitted changes, it shows the number of changed files and the lines added and removed. Click it to open [Review](review.md) (⇧⌘G).

Double-clicking empty space in the titlebar zooms or minimizes the window, following your macOS setting; on Linux it maximizes the window or restores it.

On Linux the titlebar also holds a menu button at its left, which opens Impulse's menus (File, Edit, View, Git, Window and Help). Impulse draws the window's frame itself where the window manager allows it: minimize, maximize and close sit at the titlebar's right end, right-clicking its empty space opens the window menu, and the window's edges and corners resize it. Otherwise the window manager's own frame is used.

### Sidebar

At the window's left edge is the **Activity Rail**, a strip of icons that choose what the panel beside it shows. From top to bottom, with the shortcut on macOS and on Linux:

- **Workspaces & Tasks** (⌥⌘1, Ctrl+1): the workspace you're in with its agents, tasks and tabs, and the others to switch to. See [Workspaces](workspaces-and-tabs.md#workspaces).
- **Files** (⌥⌘2, Ctrl+2): the file tree with git status. See [Files panel](workspaces-and-tabs.md#files-panel).
- **Git Changes** (⌥⌘3, Ctrl+3): staging and committing. See [Git](git.md).
- **Git History** (⌥⌘4, Ctrl+4): the repository's commits. See [History](history.md#the-history-panel).
- **Search** (⌥⌘5, Ctrl+5): find and replace text in the project. See [Search panel](workspaces-and-tabs.md#search-panel).
- **Agent Activity** (⌥⌘6, Ctrl+6): what every coding agent is doing, over the window's content. See [Agent Activity](agents.md#agent-activity).
- **Settings**, at the bottom, opens Settings in a tab.

Badges count changed files and agents waiting for you. Click the button of the panel that's showing to hide the sidebar. See [The sidebar](workspaces-and-tabs.md#the-sidebar).

### Center

The selected tab fills the center: a terminal, an editor, Review, History, Settings and so on. A tab can be split into panes that show several of these side by side. See [Split panes](workspaces-and-tabs.md#split-panes).

### Input bar

Under the focused terminal is the input bar, where you type commands in a multi-line editor with shell highlighting, history and completions. Chips above it show how the last command ended, and the shell, folder or branch when they differ from the workspace's. While a full-screen program or an agent's interface owns the terminal, the input bar steps aside and your keys go straight to the program. See [Terminal](terminal.md).

### Status bar

Along the bottom, the status bar follows what's in front. A terminal shows its shell and folder, with **Split**, **History** and **Start Agent**; a coding agent its state, with **Compose**, **Review Turn** and **Turns**; an editor the cursor position, indentation and language. Problems and the ports your programs listen on show there too. See [Status bar](workspaces-and-tabs.md#status-bar).

### Notices

Short messages, such as the notice after you close a tab, appear at the top right of the window, some with a button such as **Undo**. **Toast notifications** (`toast_position`) in Settings ▸ General ▸ Window moves them. If `settings.json` can't be read, a banner under the titlebar says so and offers **Open Settings File**.

## Open a project

Impulse works in **workspaces**: a folder you open gets its own tabs, file tree and git state, and a place in the sidebar. Opening a folder that is already open in the window switches to it.

### From Impulse

- **File ▸ Open Folder as Workspace…**, then choose the folder and click **Open**.
- **File ▸ Open…** (⌘O) accepts a file or a folder: a file opens in an editor tab, a folder opens as a workspace.
- Press ⌃⌘O (**File ▸ Switch Workspace…**) to open the palette's workspace list. It shows open workspaces, then folders you opened recently (marked `recent`), then **Open Folder as Workspace…**.
- Click **New Workspace** at the bottom of the sidebar's Workspaces panel (⌃⌘W, Ctrl+Alt+W on Linux).

When the window holds nothing but its untouched first terminal, the folder replaces it, so you don't end up with an empty Scratch workspace beside your project.

### From an Impulse terminal

Inside any Impulse terminal the `impulse` command-line tool is on your `PATH`:

```sh
cd ~/Code/trailhead
impulse open .            # open the folder as a workspace
impulse open src/server.ts:42   # open a file at a line
```

It only works in terminals that Impulse started. See [Command-line tool](cli.md) for every command.

### From Finder or the command line

On macOS, Impulse is listed as an editor for source files, so you can choose it in a file's **Open With** menu in Finder; the file opens in an editor tab.

On Linux, run `impulse-app` with a folder or files, for example `impulse-app ~/Code/trailhead`. A folder opens as a workspace and files open in editor tabs. If Impulse is already running, its front window takes them and comes forward.

### What a folder workspace changes

In a folder workspace:

- The file tree stays on the folder, whatever folder the terminal `cd`s into.
- The titlebar, status bar and Changes panel show the folder's repository.
- New terminals (⌘T) start in the folder.

In Scratch, the file tree and git state follow the active tab instead: the terminal's current folder, or the folder of the file you're editing. More in [Workspaces, tabs and panes](workspaces-and-tabs.md).

## Workspace trust

Some things Impulse does without being asked can run code from the project itself:

- **Language servers.** Some run the project's build scripts and tools (`rust-analyzer` runs `build.rs`; ESLint loads the project's config and plugins).
- **Formatters and commands on save**, which load project configuration.
- **Background fetch**, which follows the repository's own git configuration (ssh commands, credential helpers).

So these only run in folders you trust. Everything you run yourself, such as terminals, editing and git actions, works the same in every folder.

### The trust prompt

When you open a folder that isn't trusted, Impulse asks:

![The trust sheet asking "Do you trust the files in “trailhead”?", with the Trust Folder and Stay Restricted buttons and a checkbox to trust everything in ~/Code](images/getting-started-trust-prompt.png)

- **Trust Folder** trusts the folder and everything inside it. Language servers start for its open files right away.
- **Stay Restricted** keeps it restricted. Impulse doesn't ask again about that folder until you quit.
- **Trust everything in “~/Code”** (when shown) trusts the parent folder instead, so every project you keep there is trusted at once. It isn't offered when the parent is your home folder, `/`, `/Users`, `/Volumes` or `/home`.

Workspaces brought back by session restore don't ask; they show as restricted until you trust them. A [task worktree](tasks.md) created from a trusted repository is trusted with it.

### Restricted mode

While the active folder workspace isn't trusted, the status bar shows **Restricted** at its left end. Hover over it for a reminder of what's off, and click it to bring up the trust prompt.

![The left end of the status bar with the Restricted item](images/getting-started-restricted-status.png)

In Scratch, trust applies file by file: a file belongs to its repository's folder, or to its own folder outside a repository. When you open a file whose language server is off for that reason, a notice says so and offers **Trust…**.

### Changing your mind

These commands are in the [command palette](command-palette.md):

| Command                    | What it does                                                                                                                                                                                                                                                 |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Trust This Folder…**     | Shows the trust prompt for the active folder workspace, or for the open file's repository or folder in Scratch.                                                                                                                                              |
| **Restrict This Folder**   | Stops trusting the folder and anything trusted inside it, and for a repository its tasks too; its language servers stop, and its repositories' trusted `.impulse/project.toml` files are forgotten. If the folder is trusted because a parent folder is, a notice offers to restrict the parent. |
| **Forget Trusted Folders** | Restricts every folder until you trust it again, and forgets every trusted `.impulse/project.toml` (see [Project configuration](project-config.md#trusting-the-project-file)). Folders kept restricted, such as tasks from someone else's branch, stay restricted. |

### Turning trust off

Turn off **Ask before trusting folders** (`workspace_trust`) in Settings ▸ General ▸ Workspaces to treat every folder as trusted and never be asked.

Project actions and task setup scripts from `.impulse/project.toml` have a separate confirmation: Impulse lists the commands in the file and asks before running them the first time, and again whenever the file changes. See [Project configuration](project-config.md).

## Where Impulse keeps its files

Impulse keeps its data in `~/Library/Application Support/impulse/` on macOS and in `~/.local/share/impulse/` on Linux (`$XDG_DATA_HOME/impulse/` when that's set):

| File or folder         | What it holds                                                                                                                                                                   |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `settings.json`        | Your settings. Edit it with **Open settings.json** in the palette; changes made outside Impulse are picked up automatically. See [Settings and themes](settings-and-themes.md). |
| `session-state.json`   | Windows, workspaces, tabs and splits from the last session.                                                                                                                     |
| `scrollback/`          | Each restored terminal's saved output.                                                                                                                                          |
| `trusted-folders.json` | The folders you trust.                                                                                                                                                          |
| `history.sqlite3`      | Command history from the input bar.                                                                                                                                             |
| `themes/`              | Your own themes. On Linux they're in `~/.config/impulse/themes/` instead.                                                                                                       |

## Next steps

- Learn the window: [Workspaces, tabs and panes](workspaces-and-tabs.md).
- Get around by keyboard: [Command palette](command-palette.md) and [Keyboard shortcuts](keyboard-shortcuts.md).
- Work in the terminal: [Terminal](terminal.md).
- Run coding agents: [Agents](agents.md), and parallel work in [Tasks](tasks.md).
- Commit and review: [Git](git.md) and [Review](review.md).

## Related

- [Workspaces, tabs and panes](workspaces-and-tabs.md)
- [Command palette](command-palette.md)
- [Settings and themes](settings-and-themes.md)
- [Command-line tool](cli.md)
- [Project configuration](project-config.md)
- [Accessibility](accessibility.md)
