# Editor

Impulse's editor runs in a tab beside your terminals and works like the editor in VS Code: the same keys, commands and context menu. Impulse adds language servers, a Problems tab, project-wide find and replace, Markdown and SVG previews, and git awareness: live change marks, the commit behind any line, an editable diff view and merge-conflict buttons.

![The trailhead workspace with src/forecast.ts open in the editor, change marks in the gutter and the status bar showing the cursor position](images/editor-overview.png)

## Opening files

Every file opens in its own editor tab. A file that's already open in the window isn't opened twice: Impulse switches to its tab (and moves to the line, if you asked for one).

| From                              | How                                                                                                                                                                                                         |
| --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| The file tree                     | Click a file to preview it, double-click (or press Return) to open it for good, ⌥-click to open it beside the current tab. Right-click for **Open to the Side** and **Open with Default App**.              |
| Quick open                        | Press ⌘P (View ▸ Go to File…), type part of the path, and press Return. With nothing typed, the list starts with the files you have open. See [Command palette](command-palette.md).                        |
| Terminal output                   | ⌘-click a path such as `src/forecast.ts:42:7`. It opens at that line and column. See [Terminal](terminal.md).                                                                                               |
| The command line                  | In an Impulse terminal, `impulse open src/forecast.ts:42` opens the file; `impulse edit <file>` opens it and waits until you close the tab, which is what `$EDITOR` needs. See [Command-line tool](cli.md). |
| The menus                         | File ▸ Open… (⌘O) opens a file in a tab, or a folder as a workspace. On Linux the menus open from the button at the left of the titlebar.                                                                   |
| Finder or `impulse-app`           | On macOS, choose **Open With ▸ Impulse** on a source file. On Linux, run `impulse-app` with the file; an Impulse that's already running opens it.                                                           |
| Search results, Problems, symbols | Click a result to open the file at that spot.                                                                                                                                                               |
| An open editor                    | Drop files on it from the file tree, or from Finder or your file manager. Each opens in its own tab.                                                                                                        |

**New File** (⌘N) opens an empty, untitled editor. The first time you save it, the system's save dialog asks where to put it (starting in the current folder; on Linux without a desktop portal, Impulse asks for the path instead), and the editor then picks the language from the file name.

Some files don't open as text:

- **Images** (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`, `.ico`, `.tiff`, `.tif`) open in an image tab. See [Image tabs](#image-tabs).
- **Binary files** (anything with a NUL byte in its first 8 KB) don't open. A message offers **Open in Default App**, or **Reveal in Finder** (**Show in File Manager** on Linux) for a file that would run when opened (a program, a script such as a `.py` or `.command`, an app or an installer, or a symlink to one).
- **Files that aren't UTF-8** don't open either, so a save can't overwrite them with the wrong encoding. The same **Open in Default App** button appears.
- **Files over 10 MB** don't open: a message says the file is too large for the editor and offers **View in Terminal**, which pages through it with `less` in a new terminal tab.
- **Files over 5 MB** open read-only, so the editor stays responsive. They aren't reloaded on every write either: when one changes on disk, "_file_ changed on disk." appears with a **Reload** button.

The same limits apply when an open file grows: past 5 MB it turns read-only (unless it has unsaved changes) and stops reloading on its own, and past 10 MB the editor keeps what it shows and offers **View in Terminal** instead.

Text files that start with a UTF-8 byte-order mark keep it when you save.

### Preview tabs

A single click in the file tree shows the file in a _preview tab_, whose title is in italics. The next file you click replaces it, so browsing the tree doesn't fill the tab bar. The tab becomes a normal one when you:

- double-click the file in the tree, or double-click the tab,
- start editing the file, or
- open the same file another way (quick open, Return in the tree, a search result).

Each workspace has at most one preview tab. To always open files in normal tabs, turn off **Preview files from the file tree** (Settings ▸ Editor ▸ Behavior, `editor_preview_tabs`). Pinning tabs is covered in [Workspaces and tabs](workspaces-and-tabs.md).

## Working in the editor

The editor behaves like the one in VS Code, with a few changes so it fits with the rest of the window:

- **⌘-click** a symbol to go to its definition (the symbol underlines while you hold ⌘). **⌥-click** adds another cursor.
- **⌘F** (Edit ▸ Find…) opens the find bar at the top of the editor, with toggles for matching case, whole words and regular expressions. The arrow at its left (or ⌥⌘F) shows the replace field.
- **⌘G** (Edit ▸ Go to Line…) opens the palette's line mode: type `42` or `42:7` and press Return.
- **⇧⌘O** is Impulse's Go to Symbol in File (see [Go to symbol](#go-to-symbol)), not VS Code's outline.
- The editing keys work as in VS Code, though Impulse uses the same keys elsewhere: **⌘D** adds the next occurrence of the selection (not Split Right), **⌥⌘↑** and **⌥⌘↓** add a cursor above or below (not Focus Pane Above and Below), and **⇧⌘↩** inserts a line above (not Zoom Pane). They stay the editor's while you edit whatever you bind to them; the pane commands are in **View ▸ Panes** and the palette.
- Where else VS Code's editor and Impulse use the same keys, Impulse's command runs: **⌘G** is Go to Line (in the find bar, Return and ⇧Return or F3 and ⇧F3 step through matches) and **⇧⌘G** opens Review. The editor keeps the keys of Impulse's terminal-only commands: **⌘I** shows suggestions, **⇧⌘K** deletes the line and **⇧⌘Space** shows parameter hints. Removing or changing an Impulse shortcut in Keyboard Shortcuts gives its keys back to the editor.
- Right-click for the editor's context menu (Go to Definition, Go to References, Peek Definition, Rename Symbol, Format Document, Show Code Actions, Command Palette and so on). Impulse adds **Show Commit for This Line**.
- **⌘=**, **⌘-** and **⌘0** make the editor and terminal text bigger, smaller, or back to 14 pt.

When an editor tab is focused, the status bar shows the cursor position (`Ln 42, Col 7`; click it to go to a line), the indentation (`Spaces: 4` or `Tab Size: 4`; click to switch spaces/tabs, change tab width or convert indentation), the line ending (`LF` or `CRLF`; click to switch), the encoding (`UTF-8`), and the language (click to override the syntax highlighting mode for the session). For Markdown and SVG files it also has a **Preview** button.

A dot on the tab means the file has unsaved changes.

### Breadcrumbs

A breadcrumb bar runs along the top of editor tabs (toggleable via **Breadcrumbs**, `editor_breadcrumbs`, in Settings ▸ Editor ▸ Display). In split tabs with [pane headers](workspaces-and-tabs.md#pane-headers-and-rearranging-splits) enabled, the breadcrumb bar and pane header merge into one single row.

- **Path segments:** the workspace-relative path (`src › lib › cache.ts`). Click any folder segment to list and open sibling files in that directory, or click the filename to switch between files in the same folder.
- **Symbol path:** when a language server is attached, the enclosing symbol chain at the cursor (`TTLCache › get`) follows the filename. Click any symbol segment to jump to sibling symbols at that nesting level.
- **File actions** (on the right): toggle **Diff View**, toggle **Preview** (for Markdown and SVG files), and **Copy Relative Path**.

### Editor settings

These are in Settings ▸ Editor (⌘,). The key is the name in `settings.json`; [Settings and themes](settings-and-themes.md) covers the file.

| Setting                                                                               | Key                               | Default                    |
| ------------------------------------------------------------------------------------- | --------------------------------- | -------------------------- |
| Font family                                                                           | `font_family`                     | `JetBrains Mono` (bundled) |
| Font size                                                                             | `font_size`                       | 14                         |
| Font ligatures                                                                        | `font_ligatures`                  | On                         |
| Line height (in points; 0 uses the font's own)                                        | `editor_line_height`              | 0                          |
| Tab width                                                                             | `tab_width`                       | 4                          |
| Insert spaces instead of tabs                                                         | `use_spaces`                      | On                         |
| Indent guides                                                                         | `indent_guides`                   | On                         |
| Line numbers                                                                          | `show_line_numbers`               | On                         |
| Breadcrumbs (clickable file path and enclosing symbol bar)                            | `editor_breadcrumbs`              | On                         |
| Word wrap                                                                             | `word_wrap`                       | Off                        |
| Minimap                                                                               | `minimap_enabled`                 | Off                        |
| Highlight current line                                                                | `highlight_current_line`          | On                         |
| Bracket pair colors                                                                   | `bracket_pair_colorization`       | On                         |
| Render whitespace: None, Boundary, Selection, Trailing, All                           | `render_whitespace`               | Selection                  |
| Right margin                                                                          | `show_right_margin`               | On                         |
| Right margin column                                                                   | `right_margin_position`           | 120                        |
| Sticky scroll (keep enclosing scopes pinned at the top)                               | `sticky_scroll`                   | Off                        |
| Scroll beyond last line                                                               | `scroll_beyond_last_line`         | Off                        |
| Smooth scrolling                                                                      | `smooth_scrolling`                | Off                        |
| Lines kept around the cursor                                                          | `editor_cursor_surrounding_lines` | 3                          |
| Cursor style: Line, Block, Underline, Thin line, Block outline, Thin underline        | `editor_cursor_style`             | Line                       |
| Cursor blinking: Blink, Smooth, Phase, Expand, Solid                                  | `editor_cursor_blinking`          | Smooth                     |
| Auto-close brackets: Always, Language defined, Before whitespace, Never               | `editor_auto_closing_brackets`    | Language defined           |
| Code folding                                                                          | `folding`                         | On                         |
| Save when focus leaves the editor                                                     | `auto_save`                       | Off                        |
| Vim keybindings                                                                       | `editor_vim_mode`                 | Off                        |
| Preview files from the file tree                                                      | `editor_preview_tabs`             | On                         |
| Highlight matches of the selection                                                    | `editor_selection_highlight`      | On                         |
| Highlight occurrences of the symbol                                                   | `editor_occurrences_highlight`    | On                         |
| Inlay hints: On, Off, While holding ⌃⌥, Hidden while holding ⌃⌥                       | `editor_inlay_hints`              | On                         |
| Word-based suggestions: Off, Current file, Files of the same language, All open files | `editor_word_based_suggestions`   | Files of the same language |

Changes apply to open editors right away.

Files can have their own tab width and indentation: add a row for their pattern under **File types** in Settings ▸ Automation (for example `*.go` with **Tabs**, or `*.md` with tab width 2). A row's choices override **Tab width** and **Insert spaces instead of tabs** for the files it matches; see [Settings and themes](settings-and-themes.md#file-types).

## Saving

Press **⌘S** (File ▸ Save) to save the focused editor. If **Save when focus leaves the editor** is on, Impulse also saves a modified file whenever you click or switch away from its editor.

Each save runs the same steps: write the file, run its formatter if one is set up, tell the language servers, run any matching commands on save, and refresh the git change marks and the file tree's git status.

### Closing with unsaved changes

Closing a tab or pane (⌘W) that holds an editor with unsaved changes asks first, in an **Unsaved Changes** sheet:

- **Save & Close** saves the way ⌘S does (asking for a name if the file is untitled, then running the formatter and commands on save) and closes once the save has landed. If the save fails, the tab stays open.
- **Don't Save** closes and drops the changes.
- **Cancel** keeps the tab.

When a tab has several modified editors in split panes, you're asked about each in turn. Quitting asks the usual "Do you want to save the changes made to…?" question for each modified file; its **Save** is the same full save.

### When a file changes on disk

Agents, git and other tools often rewrite files you have open. Impulse watches every open file:

- If the editor has no unsaved changes, it reloads the new contents as one edit: the cursor, selection and scroll stay where they were, and ⌘Z brings back what you had before the reload.
- If you have unsaved changes, it leaves your buffer alone and shows "_file_ changed on disk while you have unsaved edits." with a **Reload** button, which discards your edits and loads the disk version.
- If you then save anyway, a sheet says the file changed on disk and offers **Save Anyway** (your version replaces theirs), **Reload from Disk** (theirs replaces yours) or **Cancel**.

### Format on save and commands on save

You can have Impulse run a program after saving files that match a pattern, for example a formatter or a code generator. Both are set up in Settings ▸ Automation:

- **Commands on save**: click **Add**, then fill in a name, a file pattern and the command with its arguments. Tick **Reload** when the command rewrites the file you saved, so the editor shows the result.
- **File types**: click **Add**, enter a file pattern, and type the formatter command in the **formatter (optional)** field, for example `prettier --write {file}`. A formatter always reloads the file afterwards.

The same lists live in `settings.json` as `commands_on_save` and `file_type_overrides`:

```json
{
  "commands_on_save": [
    {
      "name": "Regenerate routes",
      "file_pattern": "*.ts",
      "command": "gen-routes",
      "args": ["--quiet", "{file}"],
      "reload_file": false
    }
  ],
  "file_type_overrides": [
    {
      "pattern": "*.ts",
      "format_on_save": {
        "command": "prettier",
        "args": ["--write", "{file}"]
      }
    }
  ]
}
```

How these commands run:

- **Patterns** are `*` (every file), `*.ext` (an extension, any case) or an exact file name such as `Makefile`. The first file-type entry with a formatter that matches wins.
- The command runs **in the saved file's folder**, with the arguments you gave. `{file}` in an argument is replaced with the saved file's full path (also inside a longer argument, such as `--stdin-filepath={file}`); without it, Impulse doesn't add the path, so use arguments that tell your tool what to work on (`.` for the folder, for instance).
- There's no shell: no pipes, `&&`, globbing or `~`. The command must be a plain program name or an absolute path. A relative path such as `./node_modules/.bin/prettier` isn't run.
- A plain program name is looked up in your login shell's `PATH`, the same one language servers get, so Homebrew, npm and other tools you can run in a terminal are found even when you open Impulse from the Dock or your desktop's app launcher.
- Output isn't shown while a command works. If a command fails (exits with an error, or can't be started), a notification names it and the file, with the first line of its error output, for example "Formatter “prettier” failed on forecast.ts." and "[error] src/forecast.ts: SyntaxError: Unexpected token (12:3)".
- The editor shows a formatter's result (or a command's, with **Reload** ticked) as one edit that ⌘Z takes back. When the command fails, is stopped, or leaves the file empty, the editor doesn't show what it left in the file: it keeps the text you saved, marked unsaved. Since the file may now hold the command's leftovers, or another program's change made while it ran, saving again asks before replacing it.
- A formatter, or a command on save with **Reload** ticked, that runs for more than a minute is stopped. Closing a tab with **Save & Close** and quitting wait for the formatter to finish. Quitting also waits, up to 10 seconds, for commands on save that are still running.
- If you keep typing while a formatter runs, your newer text is kept (and stays unsaved) instead of the formatter's result.
- Formatters and commands on save run only in [trusted folders](getting-started.md), because they run a project's own tools and configuration.

To format with a language server instead, use **Format Document** (⌥⇧F, or right-click ▸ Format Document) before saving. It uses your tab width and spaces settings.

## Language servers

Completions, hover information, go to definition, rename, code actions, formatting and error checking come from language servers: separate programs, one or more per language, that Impulse starts and talks to over the Language Server Protocol. Impulse doesn't include any servers itself. It finds the ones on your `PATH`, and it can install the Node-based web servers for you.

### Languages and servers

| Language               | File types                                            | Servers                                                                                                  | Where they come from                                           |
| ---------------------- | ----------------------------------------------------- | -------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------- |
| TypeScript, JavaScript | `.ts` `.mts` `.cts` `.tsx` `.js` `.mjs` `.cjs` `.jsx` | `typescript-language-server`, `vscode-eslint-language-server`, `tailwindcss-language-server`, `emmet-ls` | Managed by Impulse                                             |
| HTML                   | `.html` `.htm`                                        | `vscode-html-language-server`, `tailwindcss-language-server`, `emmet-ls`                                 | Managed by Impulse                                             |
| CSS, SCSS, Less        | `.css` `.scss` `.less`                                | `vscode-css-language-server`, `tailwindcss-language-server`, `emmet-ls`                                  | Managed by Impulse                                             |
| Vue                    | `.vue`                                                | `vue-language-server`, `vscode-eslint-language-server`, `tailwindcss-language-server`, `emmet-ls`        | Managed by Impulse                                             |
| Svelte                 | `.svelte`                                             | `svelteserver`, `vscode-eslint-language-server`, `tailwindcss-language-server`, `emmet-ls`               | Managed by Impulse                                             |
| JSON                   | `.json` `.jsonc`                                      | `vscode-json-language-server`                                                                            | Managed by Impulse                                             |
| YAML                   | `.yaml` `.yml`                                        | `yaml-language-server`                                                                                   | Managed by Impulse                                             |
| PHP                    | `.php`                                                | `intelephense`                                                                                           | Managed by Impulse                                             |
| GraphQL                | `.graphql` `.gql`                                     | `graphql-lsp`                                                                                            | Managed by Impulse                                             |
| Dockerfile             | `Dockerfile`, `Containerfile`, `Dockerfile.*`         | `docker-langserver`                                                                                      | Managed by Impulse                                             |
| Shell                  | `.sh` `.bash` `.zsh`                                  | `bash-language-server`                                                                                   | Managed by Impulse                                             |
| Rust                   | `.rs`                                                 | `rust-analyzer`                                                                                          | Your `PATH`                                                    |
| Python                 | `.py` `.pyi`                                          | `pyright-langserver` (from pyright)                                                                      | Your `PATH`                                                    |
| C, C++                 | `.c` `.cpp` `.cc` `.cxx` `.h` `.hpp` `.hh` `.hxx`     | `clangd`                                                                                                 | Your `PATH`                                                    |
| Swift                  | `.swift`                                              | `sourcekit-lsp`                                                                                          | Xcode or the Command Line Tools (the Swift toolchain on Linux) |

When a language has several servers, they all run: in `trailhead`, TypeScript files get type checking from `typescript-language-server`, lint results from ESLint, and Tailwind and Emmet completions where they apply. Each request goes to the first server that supports it.

The editor has no Vue or Svelte highlighting of its own, so `.vue` and `.svelte` files are highlighted as HTML; their servers still treat them as Vue and Svelte.

Other languages (Go, Ruby, Java and so on) get syntax highlighting but no server unless you add one; see [Adding or replacing servers](#adding-or-replacing-servers). Fish scripts (`.fish`) are highlighted as shell, but `bash-language-server` doesn't run for them, since it can't read fish.

### Installing servers

**Servers on your `PATH`.** Install `rust-analyzer`, `pyright` and `clangd` with your usual tools (rustup, Homebrew, your distribution's packages, npm, …). Impulse looks them up in your login shell's `PATH`, so it finds them even when you start it from the Dock or your desktop's app launcher. `sourcekit-lsp` comes with Xcode and the Command Line Tools, and on Linux with the Swift toolchain.

**Managed web servers.** The TypeScript, web, PHP, YAML, Dockerfile, GraphQL and shell servers are npm packages that Impulse installs into its own folder, separate from your projects:

1. Make sure Node.js and npm are installed (`npm --version` works in a terminal).
2. Run **Install Web LSP Servers** from the command palette (⇧⌘P), or open Settings ▸ Language Servers and click **Install All**.
3. Wait for the "Language servers installed" message. Files you open afterwards get their servers.

The packages go into `~/Library/Application Support/impulse/lsp` on macOS and `~/.local/share/impulse/lsp` on Linux. Run the command again to update them. Updates stay within each package's current major version, so a reinstall never brings a version that works differently (TypeScript stays on 6: TypeScript 7 no longer includes the `tsserver` that `typescript-language-server` runs). The packages' install scripts don't run: none of these servers needs one. A server found on your `PATH` is used before the managed copy.

Settings ▸ Language Servers lists the managed servers, then `rust-analyzer`, `pyright`, `clangd` and `sourcekit-lsp` under "From your system", each with a check mark and the path where it was found, or "Not installed".

![Settings ▸ Language Servers, listing the managed web servers with Install All and the system servers found on PATH](images/editor-language-servers.png)

### Trusted folders only

Language servers can run a project's own code (TypeScript plugins, build scripts, config files), so Impulse starts them only for files in folders you trust. In a folder you haven't trusted, the status bar shows **Restricted**, the editor works without language features, and the first file you open shows "Language servers are off in “_folder_”: it isn't a trusted folder." with a **Trust…** button. When you trust the folder, servers start for its open files right away; when you restrict it again (**Restrict This Folder** in the palette), its servers stop and their problems are cleared. See [Getting started](getting-started.md) for workspace trust.

### How servers run

- A server starts the first time you open a file in its language, in the background, so the file opens without waiting. Opening more files of the same project reuses it, across all windows.
- Each server works on one project root: the nearest folder above the file that contains one of `Cargo.toml`, `package.json`, `tsconfig.json`, `jsconfig.json`, `pnpm-workspace.yaml`, `yarn.lock`, `package-lock.json`, `bun.lockb`, `turbo.json`, `nx.json`, `go.mod`, `pyproject.toml`, `setup.py`, `composer.json`, `Gemfile`, `deno.json`, `deno.jsonc` or `Package.swift`, or failing that, the nearest folder with a `.git`. In a monorepo, each package gets its own server. The root is never above the trusted folder the file is in: if you trust only part of a project, its servers work in that part, and with nothing that marks a root inside it, in the trusted folder itself.
- Long-running work a server reports (indexing, loading a project) shows in the status bar with its progress.
- Messages a server wants you to see (errors, warnings and information) appear as notifications.
- If a server isn't installed, you're told once, for example: "LSP server 'typescript-language-server' requires 'typescript-language-server' but it is not installed. Install them with "Install Web LSP Servers" in the command palette or Settings → Language Servers." Impulse looks for it again (at most every 15 seconds) as you keep working in the file, so once you install it, it starts without a restart.
- If a server crashes, you see "The _name_ language server stopped unexpectedly. Impulse restarts it." It comes back after a short delay that grows if it keeps crashing, and is told about the files you have open.
- Untitled files have no language server until you save them.
- A request a server doesn't answer in time is given up on, and the server is told to stop working on it: after 5 seconds for completions, hover, signature help, go to definition, highlights, inlay hints and checking where a rename starts, 10 for formatting and code actions, and 15 for the rest (the editor stops waiting at the same time). A newer request of the same kind for the same file (completions as you type, say) replaces the one still waiting.
- When you quit, every server is asked to shut down at once; any still running two seconds later is stopped.
- Links in a server's hover, diagnostic, completion or signature documentation open the way terminal links do: `http` and `https` in your browser, `mailto` with just its address, a `file` link's file in the editor, and any other kind of link only after asking, showing the full target.

### Adding or replacing servers

To add a server for another language, or run a server with different arguments, create `~/.config/impulse/lsp.json`. It has three optional keys:

- `servers`: server ids, each with a `command`, optional `args` and optional `initialization_options`.
- `language_servers`: language ids mapped to the list of server ids to run for them. This replaces the built-in list for that language.
- `root_markers`: file names that mark a project root, replacing the list above.

For example, to use `gopls` for Go files:

```json
{
  "servers": {
    "gopls": { "command": "gopls" }
  },
  "language_servers": {
    "go": ["gopls"]
  }
}
```

Language ids are the usual ones, as in VS Code (`go`, `ruby`, `java`, …), including `typescriptreact` and `javascriptreact` for `.tsx` and `.jsx`, `shellscript` for shell scripts, `fish` for fish scripts, and `jsonc`, `vue` and `svelte`. If the file has a mistake, Impulse ignores all of it.

A project can have its own settings in `.impulse/lsp.json` (or `.impulse-lsp.json`) in its folder. They apply to files in that folder and below, within its repository and the trusted folder (a file above the folder you trusted is never read); a folder deeper down with its own file uses that one instead. Because a project file comes with the code you open, it can only use `language_servers` to choose among servers that already exist (built in, or defined in your own `lsp.json`) and set `root_markers`; any `servers` in it are ignored. For example, to skip ESLint and Tailwind for TypeScript in one project:

```json
{
  "language_servers": {
    "typescript": ["typescript-language-server"],
    "typescriptreact": ["typescript-language-server"]
  }
}
```

Impulse notices when either file changes, within a couple of seconds, without a restart: files you open or edit afterwards use the new settings, open files move to the servers the new settings pick (a server that no longer serves a file closes it, and its problems for that file are cleared), and a running server whose `command`, `args` or `initialization_options` you changed is stopped and starts again with them the next time a file needs it.

## Language features

| Feature                                             | How to use it                                                                                                                                                                                                  |
| --------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Completions                                         | Appear as you type, and after the characters the server asks for (such as `.`), or press ⌃Space. **Word-based suggestions** adds words from your files to the list.                                            |
| Hover                                               | Rest the pointer on a symbol to see its type and documentation.                                                                                                                                                |
| Signature help                                      | Typing `(` or `,` in a call shows the function's parameters, with the current one highlighted.                                                                                                                 |
| Go to Definition                                    | ⌘-click, or F12. A definition in another file opens in its own tab at that line.                                                                                                                               |
| Go to Declaration, Type Definition, Implementations | Right-click and choose the command. They jump like Go to Definition, or list the choices when there are several.                                                                                               |
| Go to References                                    | ⇧F12, or right-click ▸ Go to References. Lists every use of the symbol, including its declaration.                                                                                                             |
| Highlight occurrences                               | Put the cursor on a symbol to highlight its other uses in the file, as the server finds them (without a server, other occurrences of the same word). Turn it off with **Highlight occurrences of the symbol**. |
| Inlay hints                                         | Inferred types and parameter names shown inline, if the server provides them. The **Inlay hints** setting turns them off or shows them only while you hold ⌃⌥ (or hides them while you hold ⌃⌥).               |
| Rename Symbol                                       | F2, type the new name, press Return. Renames across files; see below.                                                                                                                                          |
| Code actions                                        | Press ⌘. (Quick Fix), or right-click ▸ Show Code Actions: imports, fixes, refactorings and source actions from the server.                                                                                     |
| Format Document                                     | ⌥⇧F or right-click ▸ Format Document.                                                                                                                                                                          |
| Diagnostics                                         | Errors and warnings are underlined as the server finds them; hover for the message. All of them collect in the [Problems tab](#problems).                                                                      |

TypeScript and JavaScript errors come only from the language server, which reads your `tsconfig.json`.

### Rename and other edits across files

Each editor tab only edits its own file, so when a rename or code action changes other files, Impulse applies the change itself:

- Files open in an editor (in any window) are changed in the editor, as one undo step each, and stay unsaved until you save them.
- Files that aren't open are rewritten on disk.
- Files the change creates, moves or deletes are handled too; deleted files go to the Trash. A folder is only deleted with what's in it when the server asks for that.

When more than one file changed, a notification such as "Rename to fetchForecast: changed 6 files" appears with an **Undo** button that reverts the whole change: open editors undo their step (if it's still their latest change) and files on disk go back to what they were (if nothing has changed them since). A change limited to the current file undoes with ⌘Z like any edit.

Before a change creates, moves or deletes files, or changes files outside where it's expected to, Impulse asks: "Apply “_change_”?" lists what it would do, and nothing happens unless you click **Apply**. A rename or code action you pick may change any file in the file's repository without asking (or in the trusted folder it's in, when only part of the repository is trusted or there's no repository), so renaming something another package or crate uses doesn't ask. A change a server makes on its own stays within the server's project root (see [How servers run](#how-servers-run)). If the window closes before you answer, the change isn't made.

Impulse refuses a change that would go wrong, and tells you why: when a file changed while the server was working on it ("…changed while the language server was working on it. Try again."), when the change would move, replace or delete a file you have open, or a folder with one open in it ("Close _file_ first: the change moves, replaces or removes it."), or when it would delete a folder that isn't empty without the server asking for its contents to go too ("_folder_ isn't empty.").

Servers sometimes make changes on their own (for example after you pick a code action that runs a server command). Those are applied the same way, as long as the server is still running in a trusted folder: once a folder is restricted, its servers' changes are refused.

### Problems

Every diagnostic the language servers report, for open files and for any other files they check, is collected in the Problems tab. Open it with **Show Problems** (⌃⌘M, or View ▸ Show Problems), or click the error and warning counts in the status bar, which appear whenever there are problems.

![The Problems tab with errors and warnings grouped by file, the severity toggles and the filter field](images/editor-problems.png)

- Problems are grouped by file, files with errors first, each sorted by position. Click a file's header to collapse it.
- Each row shows the message, the server and its code (for example `eslint no-unused-vars`), and `line:column`. Click a row to open the file there.
- The three counts at the top (errors, warnings, and information and hints) are toggles: click one to hide or show that severity.
- The **Filter** field keeps problems whose message, file path, source or code contains the text.
- **Fix with Agent** sends the visible problems, as a list of `path:line:column` entries with their messages, to a coding agent running in this window (one **Send to …** item per agent), or copies the same text with **Copy as Prompt**. See [Agents](agents.md).

The tab updates live as servers report. Agents can read the same list themselves with `impulse problems` or the MCP server's `get_diagnostics` (see [Impulse's MCP server](agents.md#impulses-mcp-server)).

## Go to symbol

- **Go to Symbol in File…** (⇧⌘O, View ▸ Go to Symbol in File…) opens the palette with `@`. With nothing typed it lists the file's symbols as an outline; type to filter, then press Return to jump.
- **Go to Symbol in Project…** (⌥⌘O, View ▸ Go to Symbol in Project…) opens the palette with `#`. Type a name to search the whole project.

Both ask the language server of the file in the focused editor, so a file must be open and its server running. Otherwise the palette says "No language server for this file". See [Command palette](command-palette.md) for the other palette modes.

## Find and replace in the project

To search every file in the project, press **⇧⌘F** (View ▸ Find in Project), or click **Search** in the [Activity Rail](workspaces-and-tabs.md#the-activity-rail). The search covers the folder shown in the file tree, or every folder open in the window when **All workspaces** in the panel's header is on.

![The Search panel in the sidebar with a query, the replace field open, and results showing each match struck out and replaced](images/editor-search-replace.png)

1. Type in the **Search project…** field. Results appear as you type, grouped by file: files whose name matches, and every line that contains the text.
2. Click **Aa** to match case (otherwise the search ignores it), **ab** to match whole words, or **.\*** to use a regular expression. The sliders button shows **Include** and **Exclude** fields for file patterns.
3. Click a result to open the file at that line.
4. Press Escape to clear the field, and Escape again to go back to your tab.

Matches never span lines. In a git repository it skips files your `.gitignore` ignores. It also skips binary files and files over 1 MB, and stops after 500 matches. The results refresh when files are created, deleted or renamed.

To replace:

1. Click **Replace** under the search field to show the **Replace with…** field.
2. Type the replacement. Each result line now shows the match struck out and the replacement after it.
3. Click **Replace All** (or press Return in the replace field). A sheet asks you to confirm: "Replace in 4 files?"
4. Click **Replace All** in the sheet.

Every occurrence is replaced in every file the search covers, with the options you chose. Results you dismiss with their × are left out. When the list stopped at 500 matches, Impulse searches again for the files past it before asking, so the sheet's count includes them. Files you have open with unsaved changes are skipped (the sheet says how many); other open files reload with the change. A notification reports how many matches were replaced, and its **Undo** button, available for 20 seconds, puts the files back. A file changed since the replace (saved again, or edited and unsaved in this window) keeps its newer changes, and a notice names the files Undo left alone.

For a quick search without the panel, type `%` and the text in the palette. See [Command palette](command-palette.md).

## Previews

### Markdown

Markdown files (`.md`, `.markdown`, `.mdown`, `.mkd`, `.mkdn`) can be shown rendered:

- **Toggle Markdown Preview** (⇧⌘M, in the View menu, or the **Preview** button in the status bar) swaps the editor for the rendered page in the same tab. Do it again to go back to the text.
- **Open Preview to the Side** (in the command palette) puts the rendered page beside the editor in the same tab. Drag the divider between them to resize the split, or double-click it to reset to 50/50. It updates as you type and keeps its scroll position. Run it again to close it.

![README.md in the editor with its rendered preview beside it, including a shell code block with a Run button](images/editor-markdown-preview.png)

The preview renders GitHub-flavored Markdown, including tables, strikethrough and task lists, in your theme's colors, with syntax highlighting in code blocks. Relative image paths load from the file's folder, as long as they stay inside its repository (or its folder, outside one) and go through no symlink; absolute paths and remote images show their alt text. Clicking a web or `mailto:` link opens your browser (or mail app, with just the address); clicking a link to a local file opens it in an editor tab, under the same rule as images (inside the file's repository, or its folder outside one, through no symlink); `#anchor` links scroll the page.

Raw HTML in the Markdown isn't rendered: it's left out of the preview, and unsafe link targets are removed. This is deliberate, so a repository's README can't run anything in Impulse. Files over 1 MB aren't previewed.

**Mermaid diagrams.** Fenced `mermaid` code blocks (` ```mermaid `) render natively offline to SVG in your active theme's colors, updating live when you switch themes or edit side by side. Supported diagram types are flowcharts (`flowchart` / `graph` in `TD`, `TB`, `BT`, `LR` and `RL`, with subgraphs, node shapes, edge labels and styles), sequence diagrams (`sequenceDiagram`), state diagrams (`stateDiagram` / `stateDiagram-v2`), class diagrams (`classDiagram`), entity-relationship diagrams (`erDiagram`), pie charts (`pie`) and Gantt charts (`gantt`).

- Click **Source** in the top-right corner of a rendered diagram to inspect or select its Mermaid source (and **Diagram** to switch back). Selecting across the page with ⌘A or dragging still copies the underlying Mermaid source.
- Unsupported diagram types, syntax errors, or diagrams exceeding size and complexity limits fall back cleanly to the fenced source block with a brief note.

**Run buttons.** Code blocks marked as shell (`bash`, `sh`, `shell`, `zsh`, `fish`, `console`, `shell-session` or `terminal`) get a **▶ Run** button. Clicking it sends the block to a terminal:

- If the block has lines starting with `$ `, only those lines are sent, without the `$ `. Otherwise every line is.
- These blocks wrap instead of scrolling sideways, so you see the whole command. Control characters (escape sequences and the like) are left out.
- It goes to a terminal in the same tab (split with the preview) that's waiting at its shell prompt. If there isn't one, for example because the terminal is running an agent or vim, a new terminal opens below the editor, in the Markdown file's folder.
- A one-line command in a [trusted folder](getting-started.md) runs right away. Otherwise (the folder isn't trusted, the block has several lines, or the command could hide part of itself, with a long run of spaces or invisible characters) it's put in the terminal's input bar for you to check, and runs when you press Return. With the input bar turned off, it's copied to the clipboard instead.

For example, a `trailhead` README block containing `$ npm install` and `$ npm run dev` puts those two commands in the input bar, and they run in order when you press Return.

### SVG

SVG files open as text, highlighted as XML. **Toggle Markdown Preview** (⇧⌘M) and **Open Preview to the Side** show the drawing instead, centered on your theme's background. The side preview redraws as you edit. Scripts, `foreignObject` elements, event handlers and `javascript:` links are removed before the drawing is shown, and files over 1 MB, or declaring a size too large to draw (past about 32 million pixels on a Retina display) or one that can't be read for certain (entities defined in the file itself), aren't previewed.

### Image tabs

Opening an image (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`, `.ico`, `.tiff`, `.tif`) shows it in its own tab, scaled down to fit and centered. Images always open in a normal tab, never a preview tab. ⌥-click in the file tree or **Open to the Side** puts the image beside the current tab.

## Vim mode

Turn on **Vim keybindings** (Settings ▸ Editor ▸ Behavior, `editor_vim_mode`) to edit with Vim's normal, insert, replace and visual modes (Visual Block included). Impulse has Vim's common motions, operators, text objects, counts, registers, marks, macros, `.`, search and `:` commands such as `:s`. The current mode, and the command line while you type a `:` command, show at the right of the status bar.

- `:w` saves (like ⌘S), `:q` closes the tab, `:wq` saves and closes, and `:x` saves if there are unsaved changes, then closes. `:q` (and `:q!`) with unsaved changes asks first, like closing the tab any other way.
- ⌘ shortcuts keep working as usual. On Linux, Vim's own Ctrl keys (such as Ctrl-F, Ctrl-D and Ctrl-V) come before Impulse's commands outside insert mode, and Ctrl-C leaves insert and visual mode.
- In the [diff view](#diff-view), Vim keybindings work on the editable side.
- The setting applies to every editor tab as soon as you change it.

## Git in the editor

For files in a git repository, the editor shows what has changed since the last `git add`, finds the commit that last changed a line, and has buttons for resolving merge conflicts. For committing, branches and the Changes panel, see [Git](git.md).

### Change marks

A colored bar in the gutter, to the left of the text, marks every line that differs from the file's staged version (the index, which is the last commit's version when nothing is staged): one color for added lines, one for changed lines, and a small mark where lines were removed. The same colors appear along the scrollbar. The marks follow your typing, before you save. In a file git doesn't track yet, every line is marked as added. Files outside a repository, or ignored by it, have no marks.

Click a mark to open a _peek_ under the change:

![A peek under a changed line in src/forecast.ts, showing the original lines and the Revert, Stage, Diff and Review buttons](images/editor-git-peek.png)

- The title says what changed: "2 lines added", "1 line removed" or "Changed 3 lines (was 2)". Below it are the original lines.
- **Revert** puts the original lines back in the editor. It's an ordinary edit: ⌘Z brings your change back, and nothing is written until you save.
- **Stage** stages this change (`git add` of just this hunk). Staging works on the saved file, so if the file has unsaved changes it's saved first (with its formatter and commands on save, like ⌘S). When it works you see "Staged the change", and the mark disappears.
- **Diff** opens the [diff view](#diff-view) for the whole file.
- **Review** opens the Review tab on its Unstaged scope, at this file. See [Review](review.md).
- **✕**, or clicking the mark again, closes the peek.

### Show Commit for This Line

To find out who last changed a line, and when, right-click and choose **Show Commit for This Line**. History opens with the commit that last changed the cursor's line selected, showing its author, date and changes. It works with unsaved edits too; a line that isn't committed yet has no commit, so nothing opens.

To see every commit that touched the file, use **Show History of This File** (⌃⇧⌘H). See [History](history.md).

### Diff view

**Toggle Diff View** (⌥⌘G, Git ▸ Toggle Diff View, or the **Diff** button in a peek) shows the focused file side by side with its staged version, in the same tab.

![The diff view of src/forecast.ts: the staged version on the left, the editable working copy on the right, and the bar with the change count and navigation buttons](images/editor-diff-view.png)

- The left side is the staged version and is read-only. The right side is your live buffer: you can type in it, language features work, ⌘S saves, and the diff updates as you edit.
- The bar at the top shows the file name, "Index ↔ Working copy", and a summary such as "2 changes +5 −2".
- **↑** and **↓** jump to the previous and next change.
- **Inline** shows both versions in one read-only column; the button then reads **Side by Side** to switch back.
- Long runs of unchanged lines are folded away, leaving three lines of context around each change.
- **Done**, or ⌥⌘G again, returns to the normal editor with the cursor where you left it.

The diff view is only for files in a git repository; otherwise you see "This file isn't in a git repository." To compare against other commits or branches, use [Review](review.md).

### Merge conflicts

When a file contains conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`, and optionally a `|||||||` base section), the editor tints the two sides and puts a bar above each conflict:

![A merge conflict in src/lib/units.ts with the Accept Current, Accept Incoming and Accept Both buttons above it and the two sides tinted](images/editor-conflict.png)

- **Accept Current** keeps your side (the part after `<<<<<<<`, for example `HEAD`).
- **Accept Incoming** keeps the other side (the part before `>>>>>>>`, for example `units-precision`).
- **Accept Both** keeps your side followed by the incoming side.

Each choice replaces the whole block, markers included (a base section is dropped), as one edit you can undo with ⌘Z. The bar names the two sides ("HEAD ⟷ units-precision"); when the file has more than one conflict it also shows "1 of 3" and **↑**/**↓** buttons to move between them. **Go to Next Merge Conflict** and **Go to Previous Merge Conflict** are also in the editor's right-click menu while the file has conflicts.

You can also edit the block by hand. When the last conflict in a file git lists as conflicted is gone, a notification says "No conflicts left in units.ts." with **Save & Mark Resolved**, which saves the file and stages it as resolved. Resolving whole merges, rebases and cherry-picks is covered in [Git](git.md).

## Sending code to an agent

Select some code and run **Send Selection to Agent** from the command palette. Impulse sends the selection, with the file's path and line numbers (for example "In @src/forecast.ts, lines 12–30:" followed by the code), to a coding agent running in a terminal in this window: preferably one in the same workspace that's waiting for you. Impulse only types into the agent's terminal; it never calls an AI model itself. See [Agents](agents.md).

## Splitting editors

Any tab can be split into panes, so you can put two files, or a file and a terminal, side by side. **Open to the Side** (or ⌥-click) in the file tree opens a file in a new pane to the right of the current tab; **Split Right** and **Split Down** add a terminal pane beside or below it. A file can only be open once per window, so selecting a file that's already open takes you to it. See [Workspaces and tabs](workspaces-and-tabs.md) for panes, focus and layouts.

## Related

- [Workspaces and tabs](workspaces-and-tabs.md): the file tree, tabs, split panes, session restore
- [Command palette](command-palette.md): quick open, `@`, `#`, `%` and `:` modes
- [Git](git.md): the Changes panel, committing, merge conflicts
- [Review](review.md): reviewing and staging changes hunk by hunk
- [History](history.md): commits, the commit behind a line, and file history
- [Agents](agents.md): sending code and problems to coding agents
- [Command-line tool](cli.md): `impulse open`, `impulse edit` and `$EDITOR`
- [Settings and themes](settings-and-themes.md): every setting, `settings.json`, keyboard shortcuts
- [Getting started](getting-started.md): workspace trust
