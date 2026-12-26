# Performance review

Review of 1.4.3 (`0484ab58`), 15 Dec 2026. Everything in it is built; "Status" says what it came to, and the sections after it are the review as written. Not user documentation: this folder isn't published to the website (`scripts/build-site.py` only builds `docs/*.md`).

## Status

Built on 15 Dec 2026 and in `main`, not released yet. 1.4.3 and the finished `main` (`ad1a7d3c`), both `dev-app` builds timed with `scripts/frames.sh`, two runs each on a busy machine:

| What                                  | 1.4.3      | Now         |
| ------------------------------------- | ---------- | ----------- |
| `docs/agents.md` preview: opening     | 106–117 ms | 12–13 ms    |
| …each scrolled frame                  | 48 ms      | 0.8–0.9 ms  |
| …drag-selecting, the slowest frame    | 241 ms     | 1.8–2.2 ms  |
| `AGENTS.md` preview: opening          | 146–147 ms | 9–16 ms     |
| …each scrolled frame                  | 79–82 ms   | 0.5–0.6 ms  |
| …drag-selecting, the slowest frame    | 107–116 ms | 1.0–1.4 ms  |
| Terminal full of text, scrolled frame | 1.0–1.1 ms | 0.2 ms      |
| …hover                                | 0.7 ms     | 0.2 ms      |

Timed while each part was built, before and after it alone:

| What                                                    | Before       | After         |
| ------------------------------------------------------- | ------------ | ------------- |
| A hook, MCP call or `impulse` command (A1)              | 257 ms       | 5 ms          |
| Review of 400 changed files in 50,000 (G2)              | 6.6 s        | 0.2–0.3 s     |
| Repository refresh, 50,000 files (G5)                   | 313–351 ms   | 138 ms        |
| Project search, 50,000 files (L5)                       | 3 s          | 0.6 s         |
| Heavy terminal output (T2)                              | 77 MB/s      | 111–114 MB/s  |
| Find next, 100,000 lines of scrollback (T6)             | 107–225 ms   | under 0.01 ms |
| Starting a terminal, main thread (L2)                   | 1.5 ms       | 0.03 ms       |
| fish's prompt hook (S1)                                 | 9.3 ms       | 0.85 ms       |
| A key in a 100 KB line (E6)                             | 130 ms       | 14 ms         |
| Turning on word wrap, 10,000 lines (E5)                 | 250 ms       | 16 ms         |
| Terminal output with 20 workspaces of 6 tabs, a frame (W4) | 6.2 ms    | 0.5 ms        |
| Problems with 2,000 problems, a redraw (E4)             | 64 ms        | 1 ms          |

Left out on purpose:

- **G5's status of only the changed paths:** renames, ignore files and dropped events make it too risky for the gain.
- **The other five processes of a checkpoint (G10):** they record the files Undo and Restore need.
- **Keeping the editor's bracket guides, linked tags and find matches between keys:** a key with everything it does is 2–5 ms, so there's little to win.

Known costs: a single resize at 100,000 lines of scrollback still takes about 35 ms. Lining tabs up with the tab size, fixed afterwards, added about 2 ms to turning on word wrap in a 15,000-line file (15.7 ms against 13.7). On Linux only the folder watcher was run, in a container; the rest was type-checked.

The slowest full redraw of the window's chrome first seemed to have got longer. It hadn't: the first redraw after a pause costs more, and only the newer build had that one timed. Timed alike, it's 1.4–1.9 ms against 1.8–2.1 ms, and 3.2–3.4 ms against 3.2–4.4 ms with 20 workspaces.

## How it was measured

All on an M4 Max that was busy with other work, so absolute times are somewhat pessimistic.

- **Preview frames:** the real app (`dev-app` profile, hidden snapshot mode, 1440×900) with a timer around `Window::draw`. This is layout and paint on the CPU; presenting the frame isn't included.
- **Everything else marked "measured":** small release-mode benchmarks calling the workspace crates.
- **"Estimated"** means read from the code, not timed.

A frame has 8.3 ms at 120 Hz and 16.7 ms at 60 Hz.

## Markdown preview

| Document                                | Opening  | Each scrolled frame | Each typed character, preview beside | Each frame while drag-selecting |
| --------------------------------------- | -------- | ------------------- | ------------------------------------ | ------------------------------- |
| `README.md`, 10 KB                      | 31 ms    | 7 ms                | not measured                         | 10 ms                           |
| `docs/terminal.md`, 69 KB               | 113 ms   | 51 ms               | 66 ms                                | 263 ms                          |
| `docs/agents.md`, 85 KB                 | 133 ms   | 54 ms               | 70 ms                                | 245 ms                          |
| `docs/agents.md` ten times over, 850 KB | 630 ms   | 556 ms              | 656 ms                               | 20,274 ms                       |
| 40 short TypeScript blocks, 10 KB       | 1,236 ms | 2.5 ms              | 5 ms                                 | 3 ms                            |
| 270 one-line TypeScript blocks          | 7,812 ms | 7,582 ms            | not measured                         | not measured                    |

The same files in the editor take about 2 ms a frame.

**Built** (the fix's six steps), timed the same way with `scripts/frames.sh`. Every cause below is gone from the preview:

| Document                                | Opening | Each scrolled frame | Each typed character, preview beside | Each frame while drag-selecting |
| --------------------------------------- | ------- | ------------------- | ------------------------------------ | ------------------------------- |
| `README.md`, 10 KB                      | 11 ms   | 2.5 ms              | 6 ms                                 | 2 ms                            |
| `docs/terminal.md`, 69 KB               | 10 ms   | 1.6 ms              | not measured                         | 1.5 ms                          |
| `docs/agents.md`, 85 KB                 | 9 ms    | 2.3 ms              | 5 ms                                 | 1.3 ms                          |
| `docs/agents.md` ten times over, 850 KB | 18 ms   | 1.3 ms              | 1.4 ms                               | 0.6 ms                          |
| `AGENTS.md`, 79 KB                      | 11 ms   | 1.8 ms              | 5 ms                                 | 1.2 ms                          |

### Causes

- **M1. The whole document is built, laid out and painted every frame** (`markdown_view.rs`, `preview`, `flow_blocks`). Nothing off screen is skipped. In a profile of scrolling `AGENTS.md`, layout was 47% of the frame and painting selectable text 18%; building the element tree was about 5%.
- **M2. A paragraph with inline code becomes one element per word** (`flowed_text`), because a text's runs share one size and code is set at 0.9em. Each word registers hitboxes and selection state. Within a paragraph, each piece also copies all the pieces before it (`SelectableTextGroup::add_run` and `add_bounds` in `selectable_text.rs`), so the cost is quadratic in its length.
- **M3. Selecting is quadratic in the document.** While a selection is active, every text run registers through `register_participant`, which prunes and publishes over all participants (`text_selection.rs`).
- **M4. Highlighting compiles the grammar's queries for every code block,** on the main thread (E1 below). This is the 1.2 s open.
- **M5. The highlight cache empties itself past 256 entries** (`HIGHLIGHTS`). A document with more code blocks than that highlights them again on every frame: 7.6 s each. In practice the app hangs.
- **M6. Beside the editor, the caret's blink redraws the preview** (77 ms a blink for `AGENTS.md`): the editor and the preview are drawn by one cached view, `EditorTab`.
- **M7. Smaller per-frame work:** the buffer is copied and compared with the last text, heading slugs are recomputed, and `local_image` stats the file and looks for `.git` up the tree for each image. An SVG preview is sanitized and re-decoded on each render (`svg_preview`).

### Fix

1. Cache compiled queries (E1). Prototyped: 40 blocks open in 73 ms instead of 1,236 ms, and 270 blocks draw in 9 ms a frame instead of 7.6 s.
2. Keep highlights with the parsed document instead of in a capped global map, and compute them in the background, drawing plain text first.
3. Make the preview its own entity (`Entity<MarkdownPreview>`), drawn cached, holding the parsed blocks, slugs, image paths and highlights. It's notified only when the text changes, debounced and parsed in the background.
4. Draw it with GPUI's virtualized `list`. Limiting the page to 25 blocks, which stands in for this, took scrolled frames from 51–59 ms to 4.5–6.2 ms. **Flatten first:** list items, table rows and long code blocks need to be rows of their own. `AGENTS.md` is a few enormous blocks, and the 25-block limit left it at 67 ms.
5. Lay a paragraph with inline code out as one text. Either GPUI Kit's selectable text learns per-run sizes, or inline code is drawn at the body size with its background painted behind.
6. Make selection work over off-screen rows: ⌘A, ⌘C and a drag past the edge must take text from the document, not from painted elements. This is the main risk of step 4. `#anchor` links have to scroll by row as well.

## Do first: small and safe

| #   | What                                                                                                                                                                                                   | Cost today                                                                                  | Fix                                                                                                                                   |
| --- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| A1  | `control_server.rs` `serve` checks for the reply once, then sleeps in a 250 ms `poll` the reply can't wake. Every hook, MCP call and `impulse` command waits for it                                    | 257 ms a request, 5.4 ms when fixed (measured). About 0.5 s per agent edit or shell command | Block on the reply; detect hang-ups on the side (a wake pipe in the `poll` set). Keep closing the receiver on hang-up                 |
| E1  | `SyntaxHighlighter::build_for_language` compiles its queries on every call: each editor opened, each preview code block, each side of each file in Review. Injected languages too (`resolve_language`) | TypeScript 28 ms, PHP 15, JavaScript 11, Rust 10 (measured)                                 | One `Arc<Query>` per language for the process, cached after `disable_pattern`                                                         |
| G1  | `watcher.rs` reports Impulse's own checkpoint refs as ref changes, so each agent turn refreshes every open worktree twice, with every History tab and live Review                                      | 9 worktrees of 50k files: 3.06 s of work, twice a turn (measured)                           | Ignore `refs/impulse/` in `classify_git_path` and `classify_shared_git_path`; refresh Review's "Since my last review" explicitly      |
| W1  | `new_workspace_button` opens each repository twice with libgit2, per workspace row, per frame, to name a closed menu's item                                                                            | 0.16–0.2 ms a row a frame (measured); ten workspaces, about 2 ms                            | Use `workspace.task`'s cached name, or look it up when the menu opens                                                                 |
| W2  | Each `cd` in the front terminal saves `last_directory`, which nothing reads, and so restyles every terminal and editor in every window                                                                 | 5–20 ms (estimated)                                                                         | Stop writing it; skip `refresh_windows` and `apply_settings` when no visual setting changed                                           |
| T1  | Answers to programs' queries (cursor position, colors, device attributes) wait for the main thread                                                                                                     | Up to a frame or a stall per query (estimated)                                              | Send them from the reader thread (`BackendMsg::Reply`)                                                                                |
| T2  | `drain` runs for nearly every 1 KB read: about 75,000 times a second in heavy output, hidden terminals included                                                                                        | 77 MB/s, 114 MB/s when paced (measured)                                                     | After T1: drain at once after quiet, then at most every 4 ms, or 30–50 ms when hidden                                                 |
| T3  | The grid cache never hits: alacritty always reports the cursor's line as damaged                                                                                                                       | 0.12–0.28 ms per blink, hover or keystroke (measured)                                       | A `content_changed` flag set by the reader thread. Don't just ignore the cursor's line: a character in the last column looks the same |
| T4  | Each glyph is inserted into GPUI's overlap tree by itself; the terminal never uses `paint_layer`                                                                                                       | 1.3–4.6 ms a frame at 200×60 (measured on a copy of the tree)                               | Paint each stage (backgrounds, text, underlines, images, cursor, header) in a layer                                                   |
| T5  | The sticky header shortens a long command one character at a time, shaping each                                                                                                                        | 4.75 ms a frame at 3,000 characters (measured)                                              | Cut to the width first, then shape once                                                                                               |
| S1  | `fish.sh` starts `/bin/hostname` at every prompt                                                                                                                                                       | 7 ms of a 9.7 ms prompt hook (measured)                                                     | Send `file://localhost…`, in all three scripts                                                                                        |
| S2  | `zsh.sh` encodes commands one character at a time, quadratically                                                                                                                                       | 0.5 s at 10 KB, 66 s at 100 KB (measured)                                                   | Pattern replacement in 512-byte pieces (3.6 ms and 127 ms); cut commands past 60 KB                                                   |
| W3  | Watching folders restarts the FSEvents stream once per folder, during render                                                                                                                           | 150 folders: 127 ms, 4 ms batched (measured)                                                | `paths_mut()` and one `commit()`, in the background                                                                                   |
| E2  | Superseded language-server requests are never cancelled                                                                                                                                                | Server-side queueing (not measured)                                                         | Send `$/cancelRequest` when the future is dropped                                                                                     |

## Then: larger pieces

### Git and Review

- **G2. Review opens the repository and diffs again for every file** (`scoped_diff::file_diff`). 400 files in a 50k-file repository: 9.8 s, against 0.34 s for one diff (measured, word spans left out). Add `diffs_in_scope`, show the file list first, then fill diffs in.
- **G3. Review highlights during render and drops every file's colors when one changes** (`ensure_syntax`, `merge`). Highlight in the background; keep colors for unchanged files.
- **G4. Review's background refreshes overlap, and an older one can land last and leave an old diff on screen** (`refresh_quietly`). A correctness bug, read from the code and not reproduced. One at a time, with a sequence number.
- **G5. One saved file walks the whole tree twice** (`snapshot`, then `all_statuses`). 449 ms in the 50k-file repository; 191 ms as one walk on a kept handle. Under constant writes it used 82% of a core (measured). Merge the walks, keep the handle, back off in bursts, then ask only for the changed paths.
- **G6. The edit hook and task monitor re-read status in every worktree** (`tasks::changes`), though open ones already have it. An agent's edit can wait seconds in a large repository. Reuse live snapshots; answer hooks from the last known result.
- **G7. History walks from the start for each page of 300.** 365 ms a page at 110,000 commits, with or without the skip (measured). Read 3,000–5,000 at a time.
- **G8. Holding an arrow key in History starts full work for each commit passed.** Wait about 100 ms, and stop superseded reads.
- **G9. Every open editor reopens the repository when its state changes**, hidden ones included: 20 ms a tab in the 50k-file repository (measured). Each hidden History tab also starts about 11 git processes a refresh. Mark hidden ones stale instead.
- **G10. A checkpoint runs 7 git processes** (131–233 ms, measured, in the background) and old ones are pruned once per run.
- **G11. Review's file navigator builds a row for every file each frame.** Virtualize it.

### Launch, palette and search

- **L1. Launch waits on the main thread** for a login shell, `xcrun`, `dscl` and one `git rev-parse` per restored workspace. Roughly 100–150 ms plus the user's shell startup for ten workspaces; a startup file that hangs could hold it up to 8 s. Read HEAD with libgit2 (0.08 ms), use `getpwuid_r`, capture the login environment once.
- **L2. Every restored terminal starts before the first frame**: 1.4–4.5 ms each (measured). Start visible tabs first.
- **L3. Fonts are listed at every launch**: 13–20 ms (measured), needed only when a font setting has a comma.
- **L4. Quick open throws its list away after 20 s** and waits for a full walk: 1.65 s at 50k files. `git ls-files --cached` alone takes 18 ms (measured). Keep the old list until the new one arrives.
- **L5. Project search is single-threaded and never cancelled**, so typing stacks searches up: 4.3 s at 50k files, 0.65 s for `git grep` over tracked files (measured). Add a stop flag first, then threads and streamed results.
- **L6. Autosave reads every terminal's last 2,000 rows on the main thread**: 1.8 ms each (measured), at most every 15 s.

### Terminal

- **T6. Find scans the whole scrollback twice per keystroke, holding the terminal's lock**: about 25 ms at 10,000 lines, 240–420 ms at 100,000 (measured). Count in slices in the background; skip the count when nothing matched.
- **T7. The grid, input bar, toolbelt and caret are one view**, so the spinner (8 a second), each caret blink and each key typed in the bar repaint the grid. Split the grid out. `TerminalView` itself must then be uncached, as GPUI turns caching off inside a cached view it rebuilds. Do T4 first.
- **T8. Resizes aren't coalesced**: 1.6 ms a step at 10,000 lines, 43–50 ms at 100,000 (measured). Keep only the last queued one.
- **T9. Scrollback moves a whole row at a time**, so slow trackpad scrolling looks stepped at any frame rate. Keep the remainder as a pixel offset.
- **T10. OSC 7's folder check runs under the terminal's lock**, up to 500 ms on a stalled network folder. Scan before locking.

### Editor

- **E3. Each keystroke redoes the injection pass over the whole file**, outside the 2 ms parse budget: 1.4 ms for a 25 KB Rust file, 6 ms at 168 KB, 13 ms for `settings.rs` (measured). Keep the layers the edit didn't touch.
- **E4. Problems clones, groups and lays out every row on each draw.** Virtualize and cache it; batch diagnostics.
- **E5. Word wrap re-wraps the whole file on open and on each width change**: 0.5–2 s at 10,000 lines (estimated; off by default).
- **E6. Very long lines are shaped whole each frame.** Stop at about 10,000 characters, as Monaco does.
- **E7. Large git hunks are walked line by line each frame** (`editor_git.rs`). Clamp to the visible rows.
- **E8. `DocumentLink::sync` scans the document by characters**: 0.5 ms at 256 KB, 2 ms at 1 MB a keystroke (measured).

### Window and idle work

- **W4. Any change in the window renders the whole `Workbench`.** A frame of chrome alone measured 0.8–1 ms in the snapshot window (two workspaces); more rows and tabs cost more. Make the titlebar, sidebar and status bar cached entities.
- **W5. A working agent redraws the window 13 times a second**, shown or not (`start_spinner`). After W4, notify only the views that show a ring, and not in an inactive window.
- **W6. Review, History, Problems, Settings and the other tool tabs aren't cached** (`workbench_panes.rs`), so they render with each line a terminal beside them prints. Search results (up to 500), Problems and palette rows aren't virtualized.
- **W7. The input bar's caret blinks in an inactive window**, and each terminal, hidden or not, has two blink timers and a folder poll: about 4 wakeups a second each.
- **W8. Listening ports start one `lsof` per workspace every 3 s**: about 18 ms of CPU each (measured). One call for all, or `proc_pidinfo`.
- **W9. The file tree is flattened each frame** (0.4 ms at 5,000 rows, measured) and re-listed on the main thread after file changes.

## Order

1. A1, E1 and M5: a few lines each, and the largest gains.
2. The rest of "Do first".
3. The Markdown preview's rewrite (its steps 2 to 6).
4. G2 to G6, then L1, L4 and L5.
5. W4 with W5 and W6; T7; then the rest.

Each fix should keep a number: the preview timer is worth adding to the debug build's snapshot mode, so `scripts/smoke` can fail when a frame goes over a budget.

## Already good

Parser throughput (120–160 MB/s, close to the PTY's own limit), echo latency (22 µs), text shaping caches, input bar history and completion, fuzzy matching (50k files in under 15 ms, in the background), theme loading, quitting, the Changes list, the file tree's drawing, the watcher's handling of ignored folders, and the release profile.

Not looked at closely: the Diff View, the peek, the save pipeline, semantic tokens, Linux.
