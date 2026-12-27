# Agents

Impulse recognizes coding agents such as Claude Code and Codex when they run in its terminals, shows what each one is doing, and tells you when one needs you. It records a checkpoint around every agent turn so you can review exactly what the agent changed, restore files from before it, or send review comments back.

Impulse never calls an AI model itself. The agents are the command-line programs you already use; Impulse hosts them in its terminals and watches what they do.

## Supported agents

| Agent        | Recognized command |
| ------------ | ------------------ |
| Claude Code  | `claude`           |
| Codex        | `codex`            |
| Gemini CLI   | `gemini`           |
| Aider        | `aider`            |
| opencode     | `opencode`         |
| Amp          | `amp`              |
| Copilot CLI  | `copilot`          |
| Cursor Agent | `cursor-agent`     |
| Goose        | `goose`            |
| Qwen Code    | `qwen`             |
| Crush        | `crush`            |
| Pi           | `pi`               |
| Oh My Pi     | `omp`              |
| Antigravity  | `agy`              |

Run the agent the way you normally do, in any Impulse terminal. Nothing needs to be configured for Impulse to notice it. [Hooks](#agent-hooks) make the status exact for Claude Code, Codex, opencode, Pi, Oh My Pi and Antigravity.

## How Impulse recognizes an agent

When a command starts in a terminal, Impulse looks at the terminal's foreground process shortly after it starts, then every two seconds while it runs. A process counts as an agent when:

- its executable or its first argument is one of the commands above (`claude`, `codex`, …), with or without a `.js`, `.mjs`, `.cjs`, `.py` or `.exe` extension (opencode's npm package installs it as `opencode.exe`, even on macOS);
- it's an interpreter (`node`, `bun`, `deno`, `python`, `ruby`, `uv`, `uvx`, `npx`, `pnpm`, `bunx`, or a shell such as `sh`, `bash`, `zsh`) running a script with one of those names, or a script from the agent's package (for example `node …/@anthropic-ai/claude-code/cli.js`);
- or it's one level down from the foreground process, so wrappers such as `caffeinate claude` work.

This relies on shell integration telling Impulse that a command is running (bash, zsh and fish; see [Terminal](terminal.md)). An agent that reports in through [hooks](#agent-hooks) or the `impulse status` command is tracked even without it.

Impulse stops tracking the agent when its command ends or another program takes over the terminal.

## Agent states

| State                | Glyph                         | Meaning                                                                           |
| -------------------- | ----------------------------- | --------------------------------------------------------------------------------- |
| **Working**          | A spinning ring               | The agent is taking a turn.                                                       |
| **Needs your input** | A bot with an orange dot      | The agent stopped mid-turn to ask you something: a permission prompt, a question. |
| **Finished**         | A bot with a green check mark | The agent finished a turn you haven't looked at yet.                              |
| **Idle**             | A dim bot                     | The agent is running and nothing is asked of you (or you've seen its result).     |
| **Exited**           | A dim bot                     | The agent's command ended. It leaves the Agents menu.                              |

The dot and the check mark use your theme's attention and success colors. They also differ in shape, so you can tell **Needs your input** from **Finished** without relying on color. A screen reader reads "needs attention" with the tab's title while the agent wants you.

### How the state is worked out

Without hooks, Impulse infers the state from what a terminal can see:

- Pressing Return in the agent (sending a prompt, answering a question) means **Working**.
- Output that keeps coming for about a second and a half (a spinner, streaming text) means **Working**. Output right after you type is treated as the echo of your typing.
- A spinner at the start of the terminal's title (braille dots, or Claude Code's ◐ and ◑) means **Working**, and 5 seconds after it stops means **Finished**, however much output follows.
- A progress report (OSC 9;4) means **Working** while it's shown, and **Finished** when it's cleared.
- A desktop notification from the agent (OSC 9, 777 or 99) that mentions permission, approval, allowing, confirming, "needs your input" or a question means **Needs your input**; any other notification means **Finished**.
- A bell while the agent is working means **Finished**.
- No output for 5 seconds while working means **Finished** (2 minutes for agents that report progress, since they can pause for longer).

With [hooks](#agent-hooks) installed, the agent tells Impulse directly and the guesses above are switched off (Return, permission-style notifications and a title spinner still count, as described below the table):

| Hook event                                                                        | State                                                                                                                                                                                                                                                                                                                       |
| --------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `SessionStart` (Claude Code)                                                      | **Idle**                                                                                                                                                                                                                                                                                                                    |
| `SessionEnd` (Claude Code)                                                        | **Exited** (or **Idle** on `/clear`)                                                                                                                                                                                                                                                                                        |
| `UserPromptSubmit` (Claude Code)                                                  | **Working**                                                                                                                                                                                                                                                                                                                 |
| `PermissionRequest` (Claude Code)                                                 | **Needs your input** immediately, recording the tool waiting on approval.                                                                                                                                                                                                                                                   |
| `PostToolUse` (Claude Code, shell commands and edits)                             | **Working** when it's the tool a permission request was waiting on, so a prompt answered with a number key shows it working again. Tools that finish at other times (in parallel subagents, or background tasks after the turn) change nothing.                                                                             |
| `Notification` (Claude Code)                                                      | **Needs your input** when it asks for permission or input; otherwise **Finished** if it was working. Claude Code's reminder that it's waiting, a minute after a turn, changes nothing.                                                                                                                                      |
| `Stop` (Claude Code)                                                              | **Finished**, unless subagents are still running (next row)                                                                                                                                                                                                                                                                 |
| `Stop` (Claude Code), subagents still running                                     | **Working**: the turn ended with subagents running in the background, or finished there but not yet reported to the agent, which takes another turn for each. A report that hasn't come a minute after the turn ended, or after its subagent finished if that was later, ends the wait: the agent saw the result within its turn. The status bar says "Waiting on 2 subagents". Claude Code's reminder that it's waiting for input doesn't end it; 5 minutes without output or a hook event does. |
| `StopFailure` (Claude Code)                                                       | **Finished**: an API error (a rate limit, an overloaded server) ended the turn. The notification says what went wrong, such as "Claude Code stopped: API Error: Rate limit reached".                                                                                                                                        |
| Turn complete (Codex)                                                             | **Finished**                                                                                                                                                                                                                                                                                                                |
| `start` (opencode, when a terminal loads the plugin)                              | **Idle**                                                                                                                                                                                                                                                                                                                    |
| `session.execution.started` (opencode, a prompt)                                  | **Working**                                                                                                                                                                                                                                                                                                                 |
| `permission.asked`, `form.created` (opencode, a permission request or a question) | **Needs your input**                                                                                                                                                                                                                                                                                                        |
| `permission.replied`, `form.replied` or `form.cancelled` (opencode)               | **Working**: the request was answered (a rejected permission ends the turn, which opencode then reports).                                                                                                                                                                                                                   |
| `session.execution.succeeded` or `session.execution.interrupted` (opencode)       | **Finished**, unless subagents it started in the background are still running, or finished but their results haven't reached it yet: then **Working**, as for Claude Code. A subagent's own session ending changes nothing.                                                                                                 |
| `session.execution.failed` (opencode)                                             | **Finished**: an error ended the turn, and the notification says what went wrong.                                                                                                                                                                                                                                           |
| `SessionStart` (Antigravity)                                                      | **Idle** (clears **Finished** without interrupting **Working**: Antigravity creates its conversation lazily as a turn begins)                                                                                                                                                                                                 |
| `PreInvocation` (Antigravity, its first call to the model in a turn)              | **Working**: Antigravity has no prompt event, so the turn starts here. Its later calls, after tools, change nothing.                                                                                                                                                                                                        |
| `Stop` (Antigravity)                                                              | **Finished**; **Idle** when you stopped it with Esc (`USER_CANCELED`), without a notification; **Finished** with the error in the notification when an error or one of its limits ended the turn (`ERROR`, `MAX_INVOCATIONS`, `MAX_TOKEN_BUDGET_EXCEEDED`…).                                                                |

A turn you interrupt (Esc in Claude Code) sends no `Stop`, and neither does a question you dismiss. (opencode reports an interrupted turn as ended, so it shows **Finished**. Pi's extension reports one as interrupted, so Pi, and Oh My Pi, go back to **Idle** at once, without a notification, and so does Antigravity, whose `Stop` says it was canceled.) Claude Code puts a spinner (◐ ◑) at the start of the terminal's title while it works, and ✳ when it stops, whether the turn ended or it's asking you something. So when the spinner stops and no hook event follows within 8 seconds (Claude Code reports a permission prompt after 6), the turn was interrupted: the agent goes back to **Idle**, without a notification. When the spinner starts again after a question, because you answered it, the agent is **Working** again. An agent whose title has no spinner (or Claude Code with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE` set) goes back to **Idle** after 5 minutes without output or a hook event while **Working**, or 30 minutes while it **Needs your input**. A state reported with [`impulse status`](cli.md#impulse-status) stays until the next report.

## Where the status shows

- **The tab.** A terminal tab running an agent shows the agent's glyph instead of the terminal icon, and how long a working agent has worked after its title, such as `(4m)`. Hover it for the agent's name and state.
- **The sidebar.** The active workspace's card lists its agents: how long a working one has worked, **Answer** on one that waits for you, and which have finished. Other workspaces show a turning ring while an agent works, and a dot with a count when tabs need you. The [Activity Rail](workspaces-and-tabs.md#the-activity-rail)'s Agent Activity button has a badge with how much is waiting for you.
- **The Agents pill.** In the titlebar, it counts what's waiting for you, working and finished, such as `1 waiting · 2 working · 1 finished`. Click it to open [the Agents menu](#the-agents-menu). It's hidden while all three are zero.
- **The status bar.** While the focused terminal runs an agent, it shows the agent's state, how long it has been in it, and what you can do with it. See [Agent controls in the status bar](#agent-controls-in-the-status-bar).
- **Desktop notifications.** When Impulse is in the background and an agent needs input or finishes, you get a notification: "Claude Code needs your input" or "Claude Code finished", naming the workspace and tab. Clicking one brings the window forward and focuses that terminal, and they're removed once you look at the terminal. macOS asks for permission the first time. On Linux they're sent with `notify-send`; clicking one and removing it work where your `notify-send` supports that (libnotify 0.7.10 or later).
- **The Dock.** The Dock icon bounces once when an agent wants you while Impulse is in the background, and its badge counts the terminals needing attention plus pending agent requests and Finish-ready tasks across all windows. On Linux the window is marked urgent instead, and docks and task managers that read Unity's launcher count (KDE's, Dash to Dock, Plank) show the badge.

Spinners turn only in the window in front; in a window behind it they stand still until you come back to it.

![The tab strip with three agent tabs: Claude Code working (spinner), Codex needing input (bot with an orange dot) and Gemini CLI finished (bot with a green check mark)](images/agents-tab-states.png)

**Needs you** means the same everywhere, in the pill (as "waiting"), the menu, Agent Activity and the counts: agents that need your input, requests waiting for your approval, tasks ready to finish, and messages held back because you have something typed in the agent's prompt. An agent that has **finished** isn't one of them. It's counted apart until you've looked at it.

### The Agents menu

![The Agents menu: Codex, which asks to edit a file, under Needs You with an Answer button, then the trailhead repository's other agents, one finished in fix-elevation and one working](images/agents-inbox.png)

Click the Agents pill to see what needs you and every agent in the window. It's a short form of Agent Activity, with the same rows, counts and keys. With several repositories open, the button at its top (or S) switches between all of them and the current workspace's. **Open Agent Activity** at the bottom opens the full view, and **Agent hooks…** the [hooks sheet](#agent-hooks). Esc, or a click on the pill or anywhere else, closes the menu.

### Agent Activity

![Agent Activity over a window: the list of agents on the left, with a blocked Codex selected, and on the right what it asks, with the files its turn changed and its workspace below](images/agents-activity.png)

Click the last of the panel buttons in the Activity Rail, press ⇧⌘A (Ctrl+Alt+A on Linux) or ⌥⌘6 (Ctrl+6), choose **View ▸ Sidebar Panels ▸ Agent Activity**, or run **Agent Activity** from the command palette. It covers the window's content, whichever workspace is showing, and the same button or keys (or Esc) put back exactly what was there, the sidebar's panel included. There's one per window, and it keeps its selection and what you've collapsed when you close it or switch workspaces.

To keep it on screen, pin it with the buttons at its top right: beside the current tab in a split, or in a tab of its own. While it's pinned, the button and ⇧⌘A go to it from any workspace, and **Unpin** puts it back over the window.

The list has:

- **Needs Your Action**, whatever repository it's in: requests, tasks ready to finish, and agents that are blocked or have a message held back. Each has a label saying what it is, such as New Task, Permission or Finish Task. Whatever is here isn't listed again below.
- **Each repository's agents**, with the ones in the main checkout first and each task's under the agent that started it. An agent's running subagents and what it's waiting for sit under it, and finished subagents are folded into one line.
- **Running apps**, with their repository: each server a program in one of its terminals listens on, such as "Dev server :3000", with how long it has run, the agent that started it, if one did, and **Open App** to open it in your browser. Ports that agents, language servers and Impulse open for themselves aren't listed.
- **Messages** [between agents](#messages-between-agents), newest first.

Each row leads with what the agent asks, does or last said, then names the agent and its workspace, with its uncommitted changes and how long it has been that way. A request also shows what it asks for, a message's text say, on up to three lines; one that ends in "…" goes on, and its detail, or **Review…** (Return), shows all of it. A row's main action is a button, and the others show when you hover or select it, or right-click it. Everything else about it is in the detail.

**The detail** of the selected row is on the right: what the agent asks, or its last message in full (headed **Previous message** while it works on a new turn) with its Markdown formatted, the files its latest turn changed, its messages, and its task's brief, branch, servers, problems and files that other workspaces change too. In a narrow window it takes the list's place: press → to open it and ← to go back. A subagent's report, a message and its reply are formatted too; the list's one-line previews have their words without the Markdown marks. HTML in them is shown as it was typed, never rendered, and characters that would hide or reorder text are written out (`\u{202E}`). A picture is only its description and is never loaded, and [links open as they do in the terminal](terminal.md#links-and-file-references), after asking for anything but web, mail and file links.

For an app, the detail has its URL, workspace, port and process.

**Auto-approve rules** at the top opens the settings for what agents may do without asking; see [Settings](#settings).

#### The Activity Scope panel

While Agent Activity is open from the rail, the sidebar shows **Activity Scope**: **All Workspaces**, then the workspaces under **Needs Action** and **Active**, and the rest under **Idle Workspaces**, which folds away. Click one to see only its agents, apps, requests and messages. The view's header then names the workspace; click the × beside the name, or **All Workspaces**, to see everything again.

### Answer or message an agent

When an agent waits for your input, its row and its detail say what it asks. **Answer** (A), here or in the menu, goes to its terminal with the keyboard there, so you see the whole question and its choices before you press a key.

**Message…** opens a composer in the view. While the agent waits for an answer nothing is sent: a message ends with Return, which could accept the choice highlighted in its prompt. What you wrote stays there until you've answered.

### Keys in the menu and the view

| Key                    | Action                                                                        |
| ---------------------- | ----------------------------------------------------------------------------- |
| ↑ / ↓ or K / J         | Move the selection (Home, End, Page Up and Page Down too)                       |
| → or L, Space          | Open a collapsed section, or go into the detail                               |
| ← or H                 | Leave the detail, or collapse the section                                     |
| Return                 | Go to the agent's terminal, or review the request                             |
| A                      | The row's main action: answer, approve, send, land, insert the held message   |
| D                      | Decline the request                                                           |
| R                      | Review the agent's last turn                                                  |
| M                      | Message the agent                                                             |
| F                      | Finish the agent's task                                                       |
| O                      | Show the files other workspaces change too                                    |
| P                      | Show the workspace's problems                                                 |
| W                      | Open the subagent's worktree                                                  |
| G                      | Go to the other end of a wait or a message                                    |
| Y                      | Copy the subagent's report or the message                                     |
| S                      | All repositories, or only this one (the menu only)                            |
| X                      | Clear finished messages (Agent Activity only)                                 |
| Z                      | Show or hide cleared messages (Agent Activity only)                           |
| Esc                    | Leave the detail, then close                                                  |

From anywhere in the window, **Review Next Agent Request** in the command palette opens the next request or Finish-ready task. You can bind a shortcut to `review_next_agent_request` in Keyboard Shortcuts.

### Clear messages

**Clear** beside **Messages** (or X) hides the messages that are finished: answered, failed or declined. Nothing is deleted, so agents can still read every reply, and what you cleared stays hidden after a restart. Saved replies of tasks you've archived are hidden by themselves. The eye button at the top of Agent Activity (or Z) shows all of them again.

## Attention

When an agent needs input or finishes and you aren't looking at its terminal, Impulse flags the terminal as needing attention: the tab and its workspace are marked, the Dock badge (on Linux, the launcher count) counts it, and you get the notification described above.

"Looking at it" means Impulse is the active app, the window is the key window and the terminal has keyboard focus. If you're looking at an agent when it finishes, Impulse treats the turn as seen: nothing is flagged and the agent goes straight back to **Idle**.

The flag clears, and a **Finished** agent becomes **Idle**, when you:

- select the agent's tab (in the tab strip, in the sidebar, or by switching to a workspace that shows that tab);
- focus its pane in a split;
- click into the terminal;
- click its input bar;
- jump to it with ⇧⌘U or by clicking its notification or its row in the Agents menu.

## Jump to the next agent that needs you

Press ⇧⌘U (**File ▸ Next Agent Needing You**, also in the command palette) to bring forward the next agent in this window that's waiting for you. Agents that need input come first, then finished ones, most recent first. Press it again to move on to the next one; it cycles past the agent you're already looking at. If none are waiting, Impulse says "No agents are waiting for you."

## Agent controls in the status bar

![The status bar under a Claude Code terminal: the agent, "Finished" with how long ago, and the Compose, Review Turn and Turns buttons](images/agents-toolbelt.png)

While an agent runs in the focused terminal, the [status bar](workspaces-and-tabs.md#status-bar) at the bottom of the window shows:

- The agent's name and its status: "Working · 42s", "Needs your input", "Finished 2m ago" or "Idle", followed by the message from its last [`impulse status`](cli.md#impulse-status), if any.
- The terminal's folder (click it to copy its path) and shell.
- **Compose** (⌘I): opens the [composer](#the-composer).
- **Review Turn**: reviews the agent's last turn. It's dimmed until a turn has been recorded.
- **Turns**: a menu of the agent's 12 most recent turns, each with **Review Turn 3 · 3:42 PM** and **Restore Files to Before Turn 3 · 3:42 PM…**. A turn still in progress is marked "(running)". See [Checkpoints and turns](#checkpoints-and-turns).
- **Message waiting · Insert**: a [message](#messages-between-agents) is held back because you have something typed in the agent's prompt.
- **Subagents** (Claude Code, opencode, Oh My Pi and Antigravity with [hooks](#agent-hooks)): once the agent starts subagents, "Subagents · 2 running", or "Subagents · 5 done" once none run. Its menu lists each one by what it was asked to do, with its state and the last tool Impulse heard it use ("Fix the parser — running, Edit"). A finished one has **Copy Report** (its last message), and one working in a worktree of its own (Claude Code's) has **Open Worktree**. The list starts over when the agent starts subagents again after all of them finished.

While the agent waits for subagents it left running in the background, the status reads "Waiting on 2 subagents · 40s" instead of "Finished", and the Agents menu says "2 subagents running".

## The composer

Agent prompts in a terminal are awkward for long or multi-line messages. The composer (⌘I) gives you a real editor for them.

![The composer under a Claude Code terminal, headed "Message Claude Code", with a draft ending in "@src/ph" and the @ mention list above it showing src/photos.ts](images/agents-composer.png)

1. Focus the agent's terminal and press ⌘I (**File ▸ Compose Message to Agent**, **Compose Message to Agent** in the palette, or **Compose** in the status bar).
2. Type your message. Return starts a new line.
3. Type `@` anywhere in your message (at the start of the text, or after whitespace, a new line, `(` or `[`) and part of a file name to mention a file from the workspace. Choose with ↑ and ↓, then press Tab (or click) to insert `@path ` at the cursor.
4. Paste an image or copied files (⌘V / Ctrl+V) to insert their file paths at the cursor.
5. Press ⌘↩ to send. Impulse pastes the message into the agent's prompt and presses Return, then closes the composer and puts focus back in the terminal. While the agent [needs your input](#agent-states) it's pasted without Return, which could accept the choice highlighted in its prompt, and Impulse says so.

| Key    | In the composer                                                              |
| ------ | ---------------------------------------------------------------------------- |
| ⌘↩     | Send: paste into the agent and press Return                                  |
| ⌥⌘↩    | Paste into the agent without pressing Return (the composer stays open)       |
| Return | New line                                                                     |
| `@`    | Mention a file; ↑/↓ choose, Tab inserts                                      |
| ↑ / ↓  | In an empty composer, step through messages you've sent before (the last 50) |
| ⌃C     | Send an interrupt to the agent                                               |
| Esc    | Close the mention list, or close the composer and return to the terminal     |
| ⌘I     | Close the composer                                                           |

The composer keeps an unsent draft per terminal pane when you close it, while sent-message history (↑ / ↓) is shared across panes. It works over any program that has taken over the terminal, not only agents. In a terminal where the input bar is showing (no program has taken over), ⌘I focuses the input bar instead.

To have the composer open on its own when the focused agent asks for input, turn on **Open the composer when an agent needs input** (`agent_composer_auto_show`) in Settings ▸ Terminal ▸ Agents. It's off by default. See [Settings and themes](settings-and-themes.md).

## Send things to an agent

You can hand code, files and command output to an agent without copying and pasting.

| From            | How                                                                                                                          | What the agent receives                                                             |
| --------------- | ---------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| The editor      | Select code, then run **Send Selection to Agent** from the command palette                                                   | "In @src/forecast.ts, lines 12–18:" and the code in a fenced block                  |
| The file tree   | Right-click a file and choose **Mention in Agent**                                                                           | `@src/lib/cache.ts`                                                                 |
| A command block | Click the block's **Send to agent** button, right-click it and choose **Send to Agent**, or select blocks (⌘↑) and press ⇧⌘A | "I ran \`npm test\` in … (exit status 1). Output:" and the last 200 lines of output |
| Review          | Add comments, then choose **Send Comments to Claude Code · …** from the comments menu                                        | Your comments with their files and lines                                            |
| Problems        | Click **Fix with Agent** in the Problems panel and choose **Send to Claude Code · …**                                        | The problems the panel is showing                                                   |
| Merge conflicts | **Ask Agent** in the Changes panel                                                                                           | A request to resolve the conflicted files                                           |

The editor, file tree and command-block actions pick the agent for you: one in the active workspace that's waiting for you, else any agent in the active workspace, else any agent in the window (never the terminal the command block came from). If no agent is running in the window, Impulse says so. Review, Problems and conflicts list the running agents so you choose one.

Text is pasted into the agent's prompt without pressing Return, so you can read it and add to it first. A toast says "Sent to Claude Code. Review it in its prompt, then press Return." with a **Show** button that takes you there. If the agent is in the middle of a turn (working or waiting on a question), the text is queued instead ("Queued for Claude Code; it's sent when the current turn ends.") and pasted when the turn ends. If the agent exits first, the queued text is dropped rather than pasted into whatever runs next.

For the details of each source, see [Editor](editor.md), [Terminal](terminal.md), [Review](review.md) and [Git](git.md).

## Checkpoints and turns

A turn is one stretch of an agent's work: it starts when the agent goes to **Working** from **Idle** or **Finished**, and ends when it's **Finished**, **Idle** or exits. A question in the middle (**Needs your input**) doesn't split the turn.

At the start and end of every turn, Impulse records a checkpoint of the git repository the agent's terminal is in: every tracked file and every untracked file that isn't ignored, plus what's staged. Checkpoints don't touch your branch, staged changes or stash. Terminals outside a git repository get no checkpoints.

### Review the last turn

Press ⇧⌘I (**File ▸ Review Last Agent Turn**, or **Review Last Agent Turn** in the palette) to open Review on what the agent changed in its last turn. It uses the agent in the focused terminal, or else the most recent turn of any agent in the window's repository. The same review opens from:

- **Review Turn** in the status bar;
- **Review Turn** in the Agents menu or Agent Activity;
- **Last agent turn (Claude Code)** in Review's scope menu;
- `impulse review last-turn` in a terminal (see [Command-line tool](cli.md)).

A finished turn is shown as "Agent turn at 3:42 PM" (the start checkpoint against the end one). A turn still running is shown as "Agent turn since 3:42 PM", against the live files, and switches to the finished diff when the turn ends. The diff covers everything that changed in the repository during the turn, including edits you made yourself in that time.

If no turn has been recorded yet, Impulse says "No agent turns recorded yet in this repository."

### Review or restore an earlier turn

Open **Turns** in the status bar to pick any of the agent's 12 most recent turns:

- **Review Turn 3 · 3:42 PM** opens Review on that turn.
- **Restore Files to Before Turn 3 · 3:42 PM…** puts the repository's files back to how they were when that turn started.

Turns from an earlier day show the day too ("Turn 2 · Yesterday, 4:10 PM"). **Turns** only shows while an agent runs in the terminal: after Impulse restarts, [resume the agent](#resume-after-a-restart) and the terminal's restored turns are in **Turns** again. ⇧⌘I reviews the last one straight away, agent running or not.

To restore:

1. Choose **Restore Files to Before Turn 3 · 3:42 PM…**.
2. Confirm. The dialog explains: "Every file in the repository goes back to how it was when Claude Code started that turn. Commits are kept, and you can undo this right after."
3. Impulse takes a safety snapshot of the current files, then restores. A toast says "Restored files to before turn 3" with **Undo**.

Restoring puts back the content (and staged state) of every file the checkpoint holds. Files created after the checkpoint are left where they are, ignored files aren't touched, and commits stay as they are.

### Send review comments back

In Review, add comments on the agent's lines, then open the comments menu in Review's header and choose **Send Comments to Claude Code · …**. The comments, anchored to their files and lines, go into the agent's prompt (queued if it's busy). See [Review](review.md).

### Where checkpoints are kept

Checkpoints are commits under `refs/impulse/checkpoints/` in your repository, one folder per terminal. They're outside `refs/heads` and `refs/tags`, so a normal `git push` never sends them. The first time in each session that a turn is recorded in a repository, every 20 turns after that, and each time `impulse checkpoint` records one, Impulse deletes that repository's checkpoints older than 14 days, and any beyond the newest 200. Those of each terminal's latest turn always stay while it's open.

The list of turns (the **Turns** menu, **Review Turn** and ⇧⌘I) is saved with each terminal in your session. When Impulse restores the session, each terminal gets its latest 50 finished turns back, except turns whose checkpoints have since been pruned or are older than 14 days (they'd be pruned next); a turn that was still running when the session was saved isn't restored. When checkpoints are pruned while Impulse runs, the turns that used them leave **Turns** too. Without a restored session (**Restore session** off), the lists start empty, though the checkpoint refs are still in the repository.

You can also record a checkpoint yourself with `impulse checkpoint` (see [Command-line tool](cli.md#impulse-checkpoint)).

## Agent hooks

Without hooks, Impulse infers an agent's state from its output, which is usually right but can lag or misread a pause. Claude Code, Codex and Antigravity can call a program at key moments ("hooks"), and opencode, Pi and Oh My Pi load plugins and extensions that can. Install Impulse's hooks (for opencode, its plugin; for Pi and Oh My Pi, its extension) and the agent tells Impulse exactly when it starts working, needs you and finishes. Hooks also let Impulse [resume](#resume-after-a-restart) the agent's session after a restart.

The hooks call the `impulse` command-line tool through the `IMPULSE_CLI` environment variable, which only Impulse terminals set. In any other terminal, the hook does nothing and exits successfully, so it's safe to install them for all projects.

### Install hooks

![The Agent Integration sheet on Hooks, with Claude Code and "All projects" selected, "Not installed ~/.claude/settings.json", and a preview of the lines that will be added](images/agents-hooks-sheet.png)

1. Run **Install Agent Hooks…** from the command palette, or click **Agent hooks…** at the bottom of the Agents menu. The Agent Integration sheet opens with the list of agents on the left (each showing a live status dot and a **detected** badge when its CLI is found on `PATH`) and the **Hooks | MCP Server** switcher and preview on the right.
2. Choose **Claude Code**, **Codex**, **opencode**, **Pi**, **Oh My Pi** or **Antigravity** (or **Other** at the bottom for a generic MCP snippet).
3. For Claude Code, choose **All projects** or **This project only** (only available when the window is in a git repository). The others' are for all projects.
4. Check the status line ("Installed", "Out of date", or "Not installed", and the file that will change) and the preview of the change: added lines are marked `+`, removed lines `-`.
5. Click **Install Hooks** (or **Install All Detected** to install missing or outdated integrations for every detected agent on `PATH` in one step). Impulse shows a confirmation toast.
6. Quit and restart any agents that were already running.

Before writing, Impulse saves the previous version of the file beside it as `<file>.impulse-backup`. If the file is a symlink (as with many dotfile managers), Impulse writes through the link.

If the file changed after the sheet showed its preview (a running agent rewrote its settings, say), **Install Hooks** writes nothing. The sheet makes the preview again from the file as it is now and says "The file changed since this preview, so nothing was written. Check the change again."

### What gets written

- **Claude Code, All projects:** `~/.claude/settings.json`.
- **Claude Code, This project only:** `.claude/settings.local.json` in the window's repository. In a [task](tasks.md) workspace that's the task's folder, which is removed when you archive the task; the sheet says so and names the main checkout. Install project hooks in the main checkout instead: new tasks copy `.claude/settings.local.json` from it (unless the repository's `.worktreeinclude` leaves it out; see [Which files are copied](tasks.md#which-files-are-copied)).

Impulse adds a hook for each of the `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PermissionRequest`, `Notification`, `Stop`, `StopFailure`, `SubagentStart` and `SubagentStop` events, and for `PreToolUse` and `PostToolUse` (edits, shell commands and subagents, `"matcher": "Edit|Write|MultiEdit|NotebookEdit|Bash|Agent|Task"`), keeping your other settings and hooks. Each one looks like this:

```json
{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "command": "[ -n \"$IMPULSE_CLI\" ] && \"$IMPULSE_CLI\" hook claude || true",
            "type": "command"
          }
        ]
      }
    ]
  }
}
```

Impulse rewrites the file pretty-printed with its keys sorted. Hooks that are already there aren't added twice. Hooks installed by an older version of Impulse show as "Out of date: install again to add the newer hooks"; **Install Hooks** then adds only the missing ones.

### What the hooks tell agents

In a repository with [tasks](tasks.md), Impulse's hooks for Claude Code, opencode, Pi, Oh My Pi and Antigravity also tell the agent about the other workspaces, which it otherwise can't see, and about subagents that share a checkout (Claude Code's, opencode's from its subagent tool, Oh My Pi's from its task tool, and Antigravity's from `invoke_subagent`). Each can be turned off in Settings ▸ Terminal ▸ Agents.

| When                                                                                                                                                                       | The agent is told                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             | Setting                   |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------- |
| A session starts                                                                                                                                                           | A short summary: which workspace it's in, the others with their agents, uncommitted files and the files they share with it, and to run `impulse tasks` before merging a branch or making sweeping edits.                                                                                                                                                                                                                                                                                                                                                                                                                      | `agent_hook_task_summary` |
| It edits a file that another workspace also changes                                                                                                                        | "Impulse: src/lib/units.ts is also changed in the task fix-elevation, where Claude Code is working…" Once per file.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           | `agent_hook_shared_files` |
| The agent starts a subagent in its own checkout while other subagents that edit files are running there, or starting in the same message                                   | After the call: that they share the checkout and can overwrite each other's changes, and to give subagents that edit files their own worktree (`isolation: "worktree"`), which Impulse lists as [tasks](tasks.md#worktrees-claude-code-makes). Once per batch of subagents. opencode's subagents always share the checkout (its subagent tool has no worktree of their own to give), and its note comes after the subagent call's output. Oh My Pi's subagents share it too, and only the subagent is told, as it starts. The new subagent is told too, as it starts: to change only the files its task needs and read a file again right before editing it. Read-only subagents (Explore, Plan) don't count. | `agent_hook_subagents`    |
| A subagent edits a file that another subagent, or the agent that started it, changed while it was running, in the same checkout                                            | Before the edit: it's stopped once, with "Impulse: stopped this edit of src/parser.rs: another subagent ("Fix the lexer") changed it while you were working, in this same checkout…" and to read the file again and make the edit against what it holds now. The retry goes through. The agent itself, about to edit a file a subagent that's still running edited, is stopped once and told to let it finish first. With Claude Code hooks from before Impulse stopped edits, the same is said after the edit instead. opencode's plugin stops the edit by failing the tool call with the same reason, and so does Oh My Pi's extension where it knows the file before the edit runs (a `write`, or an `edit` given a path; an edit made as a patch gets the note after it instead).                       | `agent_hook_subagents`    |
| It runs `git merge`, `git rebase` or `git pull` on a task's branch while that task is still being worked on (its agent working or waiting for input, or uncommitted files) | Nothing: Claude Code, opencode, Pi, Oh My Pi and Antigravity stop and ask you first, showing the same reason as Impulse's own [merge question](tasks.md#merge-by-hand).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | `agent_hook_merge_guard`  |
| Its `git pull`, merge or checkout brought in a changed lock file or `Dockerfile`                                                                                           | Which files changed, and the commands from the project's [`[on_change]` rules](project-config.md#when-files-change) to run before testing. Until you've trusted the project settings, only the well-known dependency files it changed, and to reinstall dependencies.                                                                                                                                                                                                                                                                                                                                                         | `agent_hook_dependencies` |

Nothing is written into your repository or its instruction files (`CLAUDE.md`, `AGENTS.md`): it all goes through the hooks. opencode's plugin puts the summary beside opencode's own instructions (its system prompt) for the rest of the session (a subagent's note, in its own session's), and a note after the output of the edit, shell command or subagent call it's about, which the agent reads next. Codex only tells Impulse when a turn ends, so it gets none of this; it can still run `impulse tasks`.

**Codex:** `~/.codex/config.toml`. Impulse adds Codex's `notify` program at the top of the file, and a Stop hook at the end:

```toml
# Tells Impulse when Codex finishes a turn (no-op outside Impulse).
notify = ["sh", "-c", "[ -n \"$IMPULSE_CLI\" ] && \"$IMPULSE_CLI\" hook codex \"$1\" || true", "impulse-hook"]

# Gives Codex other agents' messages when a turn ends, and tells Impulse what it said (no-op outside Impulse).
[[hooks.Stop]]
[[hooks.Stop.hooks]]
type = "command"
command = '[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook codex Stop || true'
timeout = 30
```

Codex allows only one `notify` program. If your `config.toml` already sets one, Impulse leaves it and adds only the Stop hook, which reports the end of each turn too. Codex (0.145 or newer) runs a hook only once you've trusted it: run `/hooks` in Codex and trust Impulse's. The Stop hook is how [messages from other agents](#messages-between-agents) reach a Codex that's working, and how its replies come back; with only the `notify` program from an older Impulse, the sheet says the hooks are out of date.

**opencode:** a folder, `~/.config/opencode/plugins/impulse/` (under `$XDG_CONFIG_HOME/opencode` if you set `XDG_CONFIG_HOME`), with a plugin of Impulse's own for opencode 2. The preview shows its files. opencode runs one background service for all your terminals, started from whichever terminal ran `opencode` first, so the plugin has two halves:

- `tui.js` loads in each terminal running opencode, where it knows which Impulse pane it's in. It runs `impulse hook opencode <event>` through `$IMPULSE_CLI`, by its path rather than through a shell, so no alias or function can stand in for it, and does nothing outside Impulse terminals. It reports opencode starting, your prompts, permission requests and questions and their answers, and the end of each turn, with the subagents still running in the background then.
- `server.js` loads in opencode's service, where the hooks for the notes and questions above run, and follows the subagents each session starts: when each starts and stops, what it reports, and when its result reaches the session. It never uses the service's own `IMPULSE_*` variables, which belong to whichever terminal started it: it asks the terminal showing the session (through `rpc.js`), and a session no Impulse terminal shows gets nothing. A shell command the agent runs gets the variables of the terminal its session is in, so `impulse` commands in it act for that pane.

A session belongs to the last terminal that showed it. The plugin also gives opencode [Impulse's tools](#impulses-mcp-server): each call runs in the session's own terminal, through an `impulse mcp` that terminal started.

Because the files are Impulse's, they're written without a backup and replaced as a whole when a newer Impulse changes them ("Out of date"). Installing also removes `plugins/impulse.js`, the single-file plugin older Impulses installed for opencode 1 (which opencode 2 can't load). A folder holding a file that isn't Impulse's is left alone: the sheet says to rename or remove it first.

**Pi:** one file, `~/.pi/agent/extensions/impulse.js` (under `$PI_CODING_AGENT_DIR/extensions` if you set it, in your shell's startup files or Impulse's environment), an extension of Impulse's own, for Pi 1.5 or newer (`@earendil-works/pi-coding-agent`; the older `@mariozechner/pi-coding-agent` 0.x lacks the events it reports from). The button reads **Install Extension**. Pi loads it in every Pi you start; outside an Impulse terminal (no `IMPULSE_CLI`) it does nothing. A Pi that's already running picks it up with `/reload`. The extension runs inside Pi, in the pane, so it reports straight to the pane's Impulse with `impulse hook pi <event>`, by the CLI's path rather than through a shell:

- **State.** A run starting (`UserPromptSubmit`), settling (`Stop`), ending on the provider's error (`StopFailure`, with the error in the notification), or stopped with Esc (`Interrupted`: back to **Idle** without a notification, as Claude Code goes). An extension's dialog that waits for you mid-turn shows **Needs your input** until it's answered, and so does one that asks at start-up, before Pi's first turn (an MCP extension asking to allow a project's server, say): it holds the brief a task's Pi starts with, so a Pi in a task you aren't looking at shows it needs you rather than sitting **Idle**. Retries and queued messages Pi runs before it settles stay one turn.
- **The notes and questions below**, as Claude Code gets them: the other workspaces' summary goes in a section of Pi's system prompt, a note after an edit (`edit`, `write`) or shell command (`bash`) goes after the tool's output, and before a merge of a branch a task is still on Pi asks you with Impulse's reason (without a UI to ask in, as with `pi -p`, the command doesn't run).
- **Impulse's tools**, as Pi's own (`impulse_list_tasks`, `impulse_create_task`, …), from an `impulse mcp` the extension starts in the pane. Pi needs no MCP server entry.
- **Folder trust.** Before Pi loads a project's own extensions, settings and skills, it's told what Impulse thinks of the folder: a folder you trust in Impulse is trusted for that run, one Impulse keeps restricted (a task made from someone else's branch) is not, and anywhere else Pi asks as it always does. Turn this off with `agent_hook_project_trust`.
- **Resume.** The session's id, so Impulse can [resume](#resume-after-a-restart) it with `pi --session <id>`.

A Pi started by the pane's Pi (a subagent extension's, or `pi -p` run by its bash tool) gets Impulse's tools but reports nothing, so the pane shows the pane's own Pi. Pi has no subagents of its own, so there are no subagent notes for it.

**Oh My Pi:** the same file, in Oh My Pi's own folder: `~/.omp/agent/extensions/impulse.js`, or under `$PI_CODING_AGENT_DIR/extensions` if you set it (omp reads Pi's variable too, so then Pi and omp share one copy), or the profile's folder (`~/.omp/profiles/<name>/agent/extensions`) when `OMP_PROFILE` or `PI_PROFILE` chooses one; `PI_CONFIG_DIR` moves `~/.omp`. Choose **Oh My Pi** in the sheet; for omp 19 or newer (`@oh-my-pi/pi-coding-agent`, or Homebrew's `omp`). omp loads it in every omp you start (start omp again after installing). The extension sees that it runs in omp and reports with `impulse hook omp <event>`:

- **State.** A run starting and ending (an `agent_end` that won't continue: a pause for background work keeps it **Working**), its provider's error, and Esc (back to **Idle**). A tool call waiting for your approval, and omp's `ask` tool asking you something, show **Needs your input** until answered (only in omp's own interface: without one, omp decides at once).
- **The notes and questions above**, as for Pi: the summary at the end of omp's system prompt, a note after an edit (`edit`, `write`; the files an edit made as a patch changed come from what the tool reports) or shell command (`bash`) as context the model reads with the tool's result, and the merge question in omp's own dialog. Code omp runs with its `eval` tool isn't a shell command to Impulse.
- **Impulse's tools**, as omp's own, and **Resume** with `omp --resume <id>`.
- **Subagents.** omp's `task` tool runs each subagent in omp's own process, loading the extension again. That copy reports as a subagent of the pane's agent, never as the agent: when it starts and stops and what it reported (the status bar's **Subagents** menu), its edits (for the clash notes above) and its approvals. omp's subagents work in the agent's checkout. An omp started by omp's bash tool gets Impulse's tools but reports nothing, as with Pi.

omp has no folder trust question to answer, so `agent_hook_project_trust` doesn't apply to it.

Because the file is Impulse's, it's replaced as a whole when a newer Impulse changes it ("Out of date"). A file of the same name that isn't Impulse's is left alone, and the sheet says so.

**Antigravity:** `~/.gemini/config/hooks.json`, Antigravity's global hooks file, for every conversation (never a project's `.agents/hooks.json`, which is shared with everyone who clones the repository). Impulse adds hooks named `impulse` for `SessionStart`, `PreInvocation` and `Stop`, and for `PreToolUse` and `PostToolUse` on its shell, edit and subagent tools, keeping hooks of other names:

```json
{
  "impulse": {
    "PreToolUse": [
      {
        "hooks": [
          {
            "command": "[ -n \"$IMPULSE_CLI\" ] && \"$IMPULSE_CLI\" hook agy || printf '{}\\n'",
            "type": "command"
          }
        ],
        "matcher": "run_command|edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file|invoke_subagent"
      }
    ],
    "Stop": [
      {
        "command": "[ -n \"$IMPULSE_CLI\" ] && \"$IMPULSE_CLI\" hook agy || printf '{}\\n'",
        "type": "command"
      }
    ]
  }
}
```

Antigravity reads every hook's answer and refuses one it doesn't understand, so outside Impulse terminals (the Antigravity app's included), or when Impulse doesn't answer, the hook answers `{}`. Start `agy` again to load them. Hooks named `impulse` that aren't Impulse's are left alone: the sheet says to rename or remove them first.

- **State,** from its events as in the table above, and **Resume** with `agy --resume <conversation>`. Impulse's own merge question (`force_ask`) shows **Needs your input** until the command or next model call runs; Antigravity has no `Notification` hook, so its other tool and MCP approval prompts stay **Working**.
- **The notes and questions above.** The summary and notes go into the conversation as system messages. A note about an edit or a shell command can't go with the tool's result, so it comes with Antigravity's next call to the model, which follows it. The merge question uses `force_ask`, so Antigravity asks even about a command you always allow.
- **Subagents.** A subagent `invoke_subagent` starts is a conversation of its own, reporting through the same hooks: Impulse follows it as a subagent (the status bar's **Subagents** menu, its edits for the clash notes), and it never changes the agent's state or session. One started with `Workspace: "inherit"` shares the agent's checkout; `"branch"` and `"share"` give it its own, and `research` subagents only read. When a turn ends with subagents still running (its `Stop` isn't `fullyIdle`), the agent stays **Working** until the turn that takes their results ends, or a minute after they finish if none comes, and active subagent hooks keep the 5-minute silence timeout from ending the wait early.
- **Sandbox and worktrees.** Antigravity's sandbox blocks access to `$IMPULSE_SOCKET`, so shell commands such as `impulse tasks send` fail inside the sandbox; prefer Impulse's [MCP tools](#impulses-mcp-server) (`send_to_task`, `list_tasks`, `list_workspaces`, `list_turns`, …), which work inside the sandbox. When Impulse launches `agy` in a task worktree, it passes `--add-dir <common-git-dir>` so `git` commands inside `agy`'s sandbox can reach the repository's `.git/worktrees/` metadata without bypassing the sandbox.
- **Messages** from other agents reach it through its `Stop` hook while it works, and its reply is the last response in its transcript. See [Messages between agents](#messages-between-agents).

### Remove hooks

Open the sheet again, choose the same agent (and, for Claude Code, the same scope), check the preview of the lines that will be removed, and click **Remove Hooks**. Impulse shows "Removed Impulse's Claude Code hooks." (or Codex, or opencode), and keeps the previous version as `<file>.impulse-backup`, as when installing.

- **Claude Code:** Impulse removes only its own hook entries, and drops events (and the `hooks` object) that end up empty.
- **Codex:** Impulse removes its `notify` line and its Stop hook, the comment above each and the blank lines it added. A `notify` program or Stop hook that isn't Impulse's is left alone. If Impulse's lines were edited, the sheet says to remove them from `config.toml` by hand.
- **opencode:** Impulse deletes its plugin's files, and the folder once it's empty.
- **Pi**, **Oh My Pi:** Impulse deletes its extension file (one shared copy, when `PI_CODING_AGENT_DIR` makes it the same, is gone for both).
- **Antigravity:** Impulse removes its `impulse` hooks from `hooks.json`, keeping the others.

## Resume after a restart

With hooks installed, Claude Code, Codex, opencode, Pi, Oh My Pi and Antigravity report their session id to Impulse. When Impulse saves your session and later restores it, each terminal that was running one of them comes back with the command that resumes the conversation already typed into its input bar:

```
claude --resume 4f1c2a9e-…
codex resume 7d0b…
opencode --session ses_4a9f…
pi --session 0193f5a2-…
omp --resume 01a28984-…
agy --resume 8b0e7c1a-…
```

Press Return to resume, or clear it to start fresh. This only applies to Claude Code, Codex, opencode, Pi, Oh My Pi and Antigravity, and only once the agent has sent at least one hook event with its session (for opencode, a prompt: its subagents' sessions don't count, nor do Oh My Pi's or Antigravity's). See [Workspaces and tabs](workspaces-and-tabs.md) for session restore.

## The `impulse` command for agents

The `impulse` command-line tool, available in every Impulse terminal, has commands for agents and for scripts that wrap them. See [Command-line tool](cli.md) for the full reference.

| Command                                                              | Use                                                                                                                                                                                                    |
| -------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `impulse hook <claude\|codex\|opencode\|pi\|omp\|agy> [event]` | What the installed hooks run. Reads the hook's JSON from standard input (Claude Code, Antigravity, opencode's plugin, Pi's extension) or its last argument (Codex).                                                                                   |
| `impulse status <working\|waiting\|done\|idle> [message…]`           | Report a state (and a message shown with it) from a program running in this pane: a wrapper around an agent without hooks, or your own long-running script.                                            |
| `impulse notify <title> [message…]`                                  | Flag this pane and send a desktop notification.                                                                                                                                                        |
| `impulse checkpoint [message…]`                                      | Snapshot the repository under `refs/impulse/checkpoints/manual/`.                                                                                                                                      |
| `impulse tasks [--json]`                                             | List the repository's workspaces: what each task's agent is doing, uncommitted files, and the files they share with this one. `impulse tasks wait <task>` waits until that task's agent stops working. |
| `impulse tasks new <title…>`                                         | Ask for a task, with an agent started on a brief. Impulse shows New Task first. See [Tasks agents start](tasks.md#tasks-agents-start).                                                                 |
| `impulse tasks send <task> <message…>`, `impulse tasks reply <task>` | Send the agent in another task (or, with `--main`, the main checkout) a message, and read its reply. See [Messages between agents](#messages-between-agents).                                          |
| `impulse tasks subscribe <task>`, `impulse tasks events [--follow]`  | Subscribe to hook-driven lifecycle notes for a task, or read / stream structured agent lifecycle events from the 500-event log.                                                                        |
| `impulse comments`, `problems`, `blocks`, `unsaved`, `project`       | What Impulse knows about the workspace: review comments, language-server problems, other terminals' commands, unsaved files, the trusted project scripts.                                              |
| `impulse review last-turn`                                           | Open Review on the last agent turn.                                                                                                                                                                    |
| `impulse mcp`                                                        | All of the above as tools, for agents that load MCP servers. See [Impulse's MCP server](#impulses-mcp-server).                                                                                         |

## Impulse's MCP server

Hooks tell Impulse what an agent is doing. Impulse's MCP server works the other way: it gives the agent tools to ask Impulse about the work around it, and to start tasks. Any agent that loads [Model Context Protocol](https://modelcontextprotocol.io) servers can use it: Claude Code, Codex, Gemini CLI, Copilot CLI, Cursor Agent, Goose, Amp and others. opencode, Pi and Oh My Pi get the same tools from Impulse's [plugin and extension](#what-gets-written) instead. Agent Integration installs it for Claude Code, Codex and Antigravity.

The server is the `impulse mcp` command, which the agent starts itself. Each tool is one of the [`impulse` commands](cli.md#commands), so the agent gets the same answers as you do in a terminal. The server keeps nothing between calls and decides nothing: Impulse checks every call as it checks the command. Outside an Impulse terminal it starts but offers no tools, so registering it for all projects is safe.

### Install the server

1. Run **Install Impulse's MCP Server…** from the command palette. The Agent Integration sheet opens on **MCP Server**.
2. Choose **Claude Code**, **Codex**, **opencode**, **Antigravity** or **Other** (Pi and Oh My Pi get the tools from the extension).
3. For Claude Code, choose **All projects** or **This project only**.
4. Check the preview, then click **Install MCP Server**. Restart running agents to pick it up.

| Agent       | What Impulse does                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code | Runs `claude mcp add-json --scope user impulse …` (or `--scope local` for this project only), as the preview shows. Claude Code rewrites its own `~/.claude.json` while it runs, so Impulse never edits that file; it only reads it to show the status. Needs `claude` on your PATH.                                                                                                                                                                                                                                                                                                                                                                 |
| Codex       | Adds an `[mcp_servers.impulse]` table to the end of `~/.codex/config.toml`, keeping the previous file as `config.toml.impulse-backup`, as for its hook. It sets `tool_timeout_sec = 3600`: Codex gives up on a tool after 5 minutes, and `create_task` and `finish_task` wait for you.                                                                                                                                                                                                                                                                                                                                                               |
| opencode    | Nothing to install: Impulse's [opencode plugin](#what-gets-written) brings the tools. opencode 2 starts MCP servers in its background service, which every terminal shares, so a server there can't tell which pane is asking. If opencode's global config (`~/.config/opencode/opencode.json`, or the `opencode.jsonc` or `config.json` already there) still has the `impulse` entry older Impulses added under `mcp`, the sheet offers to remove it, keeping the previous file as `<file>.impulse-backup`. Only that entry goes (and an `mcp` object it leaves empty): your comments, trailing commas, key order and formatting stay as they were. |
| Antigravity | Adds an `impulse` server to `mcpServers` in `~/.gemini/config/mcp_config.json`, keeping the other servers and the previous file as `mcp_config.json.impulse-backup`. Its entry has no `env`: Antigravity doesn't expand `${…}` there, and an empty value would hide the terminal's own `IMPULSE_*` variables, which `sh -c` passes on as they are. Antigravity's MCP client enforces a 3-minute request deadline, so keep `wait_for_task`'s `timeout_seconds` below 180 seconds (for example 120–150, or the 50-second default) and call it again to keep waiting. |
| Other       | Shows the entry to add to the agent's own MCP settings, and **Copy** puts it on the clipboard.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

The entry runs the bundled `impulse` through `$IMPULSE_CLI`, and forwards `IMPULSE_SOCKET`, `IMPULSE_PANE_TOKEN` and `IMPULSE_CLI`, which tell it which window and pane it's called from:

```json
{
  "command": "sh",
  "args": [
    "-c",
    "exec \"${IMPULSE_CLI:-/Applications/Impulse.app/Contents/Resources/bin/impulse}\" mcp"
  ],
  "env": {
    "IMPULSE_CLI": "${IMPULSE_CLI:-}",
    "IMPULSE_PANE_TOKEN": "${IMPULSE_PANE_TOKEN:-}",
    "IMPULSE_SOCKET": "${IMPULSE_SOCKET:-}"
  }
}
```

The path after `:-` is the `impulse` of the app that installed it (on Linux, the one beside `impulse-app`). If you move Impulse, the sheet says the server is out of date: install it again. Remove it from the same sheet; for Claude Code that runs `claude mcp remove`. An `impulse` server that isn't Impulse's is never replaced or removed.

### The tools

The task tools (`list_tasks` to `archive_task` below) work in the agent's own repository unless it names another: by `repository`, the absolute path of any of its checkouts, or by a task's or main checkout's folder path in place of its name (`impulse tasks --repo <path> …` from a shell). One agent can then run tasks in several repositories from one place. A task in another repository is started only while that repository is open in the agent's window: `open_workspace` opens it.

| Tool                                | What the agent gets                                                                                                                                                                                                                                   | Same as                               |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------- |
| `list_tasks`                        | The repository's workspaces: branches, bases, agents and their state (including last tool, requested permission tool, and turn outcome), how many files are uncommitted, files shared with the caller.                  | `impulse tasks`                       |
| `get_task`                          | One task: also its changed files, commits ahead of its base, whether it's merged, its ports, its brief, its last turn message and outcome, and its agents with their terminals' ids. Or what became of an archived one. | `impulse tasks show`                  |
| `wait_for_task`                     | Waits until a task's (or the main checkout's) agent stops working or pauses for user input and the messages sent to it are answered, or until its timeout (50 seconds default, up to 10 minutes), returning early if a task hits **Needs your input**. `tasks` waits for the first of several. | `impulse tasks wait`                  |
| `subscribe_task`                    | Subscribes (or unsubscribes) this agent to automatic hook-driven lifecycle notes (`turn_end`, `failed`, `needs_input`, `finish_ready`, `exited`, `archived`) from a task, refusing cycles.                             | `impulse tasks subscribe`             |
| `poll_agent_events`                 | Reads or long-polls structured hook and task lifecycle events (`TurnStarted`, `TurnFinished`, `TurnFailed`, `NeedsInput`, `TaskFinishReady`, `FileOverlap`, …) since a cursor from Impulse's 500-event ring buffer.     | `impulse tasks events`                |
| `send_to_task`, `get_task_reply`    | Sends the agent in a task or the main checkout a message, and reads its reply. See [Messages between agents](#messages-between-agents).                                                                                                               | `impulse tasks send`, `reply`         |
| `create_task`                       | Asks for a new task, with an agent started on a brief. See [Tasks agents start](tasks.md#tasks-agents-start).                                                                                                                                         | `impulse tasks new`                   |
| `finish_task`                       | Opens Finish for a task and runs it up to landing, which waits for you; a note tells the agent once it's archived.                                                                                                                                    | `impulse tasks finish`                |
| `archive_task`                      | Archive Task…, with its questions and Undo.                                                                                                                                                                                                           | `impulse tasks archive`               |
| `list_review_comments`              | Your [review comments](review.md#comments) on the repository: file, lines, the code they were written on, their text, whether they're outdated or addressed.                                                                                          | `impulse comments`                    |
| `resolve_review_comment`            | Marks a comment addressed with a note. You accept or reopen it in Review.                                                                                                                                                                             | `impulse comments resolve`            |
| `get_diagnostics`                   | What the [Problems](editor.md#problems) tab shows for the workspace, errors first, at most 200, and which files are checked. It never starts a language server.                                                                                       | `impulse problems`                    |
| `list_command_blocks`               | The workspace's terminals and their recent commands, with exit status and timing, without output.                                                                                                                                                     | `impulse blocks`                      |
| `get_block_output`                  | One command's output, its last 200 lines unless the agent asks for more (at most 2,000).                                                                                                                                                              | `impulse blocks show`                 |
| `list_unsaved_files`                | Files open in the editor with edits you haven't saved, so the agent leaves them alone. Never their text.                                                                                                                                              | `impulse unsaved`                     |
| `get_project_config`                | The [project settings'](project-config.md) check and setup scripts, actions and `[on_change]` rules, and a task's ports. Only from settings you've trusted; before that, only what Impulse found itself (lock files, a Compose file).                 | `impulse project`                     |
| `open_file`, `open_review`          | Opens a file or Review in your window, without taking focus from another app. A folder isn't opened this way: that's `open_workspace`.                                                                                                                | `impulse open`, `impulse review`      |
| `list_workspaces`                   | The workspaces in your window, whatever their repository: folder, kind, branch, which is yours and which is shown, trust, tabs, unsaved files, ports, and agents with their state and terminal.                                                       | `impulse workspaces`                  |
| `open_workspace`, `close_workspace` | Opens a folder as a workspace in the sidebar, without switching the window to it unless the agent asks; closes one, by folder or name. See [Workspaces and terminals agents open](#workspaces-and-terminals-agents-open).                             | `impulse workspaces open`, `close`    |
| `open_terminal`, `close_terminal`   | Opens a terminal in the agent's workspace, as a tab or a split beside it, for a dev server or watcher you can see, with the command typed for you to run; closes one it opened.                                                                       | `impulse tab`, `impulse split`        |
| `get_editor_context`                | The file you're looking at in the workspace's editor (or looked at last), its cursor and your selection, and the other open files.                                                                                                                    | `impulse editor`                      |
| `set_status`, `notify`              | For agents without Impulse's hooks: their state in the tab and the Agents menu, and a notification. Where hooks report the agent's state, `set_status` changes nothing.                                                                                    | `impulse status`, `impulse notify`    |
| `create_checkpoint`, `list_turns`   | A snapshot of the repository, and the agent's recorded turns with their checkpoint refs. Restoring stays in Impulse.                                                                                                                                  | `impulse checkpoint`, `impulse turns` |

The tools that start or change something (`create_task`, `finish_task`, `archive_task`, `send_to_task`, `resolve_review_comment`, `create_checkpoint`, `open_workspace`, `close_workspace`, `open_terminal`, `close_terminal`), the two that read other terminals' output (`list_command_blocks`, `get_block_output`) and `get_editor_context`, only work when the server runs in the pane's own process tree, like `impulse split`; inside tmux the agent gets the rest. Tools that wait report progress every 15 seconds, and stop waiting when the agent cancels them.

Nothing an agent asks for gets past [workspace trust](getting-started.md) or the project file's trust, and Impulse still never calls a model: the server only answers the agent.

### Settings

In Settings ▸ Terminal ▸ Agents:

| Setting                                     | Key                          | Values                                     | Default     |
| ------------------------------------------- | ---------------------------- | ------------------------------------------ | ----------- |
| Agent approval prompts                      | `agent_request_prompts`      | `inbox`, `modal`                           | `inbox`     |
| When an agent asks to start a task          | `agent_task_creation`        | `ask`, `trusted_projects`, `off`           | `ask`       |
| Open tasks agents may start                 | `agent_task_limit`           | 0 (no limit) to 50, per repository         | 4           |
| Agents may read terminal output             | `agent_tool_terminal_output` | `workspace`, `window`, `off`               | `workspace` |
| When an agent opens or closes a workspace   | `agent_workspaces`           | `allow`, `ask`, `off`                      | `allow`     |
| Commands in terminals agents open           | `agent_terminal_commands`    | `type`, `run`, `off`                       | `type`      |
| When an agent sends another agent a message | `agent_task_messages`        | `ask`, `trusted_projects`, `always`, `off` | `ask`       |
| Task lifecycle notes to parent agents       | `agent_task_notifications`   | `auto`, `off`                              | `auto`      |

With `agent_task_creation` set to `off`, the server doesn't offer `create_task`; with `agent_task_messages` set to `off`, it doesn't offer `send_to_task` or `get_task_reply`; with `agent_tool_terminal_output` set to `off`, it doesn't offer the two block tools (and `impulse blocks` refuses too); with `agent_workspaces` set to `off`, it doesn't offer `open_workspace` or `close_workspace`; with `agent_terminal_commands` set to `off`, it doesn't offer `open_terminal` or `close_terminal`. Terminal output can hold secrets: `workspace` lets an agent read only the terminals of the workspace it runs in, and never the Quick Terminal.

### Workspaces and terminals agents open

An agent whose work spans projects can open another folder as a workspace with `open_workspace`. It goes into the sidebar without switching the window to it (unless the agent asks to show it), and nothing runs in it, not even a terminal, until you show it and trust it. With `agent_workspaces` set to `ask`, Impulse asks first, naming the agent.

`close_workspace` closes one by folder or by the name `list_workspaces` gives. Impulse asks you first, unless the agent opened that workspace itself and nothing runs there (no unsaved files, no programs in its terminals); then come the usual questions about unsaved files and running commands, and **Undo** brings it back. An agent can never close the workspace it runs in, and `agent_workspaces` set to `ask` makes every close ask.

`open_terminal` opens a terminal in the agent's workspace for something you should see: a dev server, a watcher, a long test run. It opens as a tab behind the one you're in, or as a split beside the agent's pane, and keeps your keyboard where it was. The command it was given is typed into the terminal's input bar and waits for you to press Return; with `agent_terminal_commands` set to `run`, it runs at once. Running at once means an agent can run commands that its own permission prompts never see, so leave it at `type` unless you trust every agent you run. The agent reads what the terminal prints with `get_block_output` (as `agent_tool_terminal_output` allows) and closes it with `close_terminal`, which only closes terminals that agent opened.

## Run agents in parallel

Several agents in one checkout get in each other's way. Give each one its own task worktree: **New Task…** (⌥⌘N) creates a branch in its own folder, opens it as a workspace and can start the agent for you. See [Tasks](tasks.md), and [Running agents in parallel](tasks.md#running-agents-in-parallel) for habits that keep their work from colliding.

The same goes for subagents. Claude Code's run in the agent's own checkout unless the Agent call gives them a worktree of their own (`isolation: "worktree"`), and Impulse lists those worktrees as [tasks](tasks.md#worktrees-claude-code-makes), each in the sidebar while its subagent works. To ask for it, tell the agent something like "run subagents that edit files with worktree isolation", or put it in your `CLAUDE.md`. opencode's subagents always work in the agent's checkout. With [hooks](#agent-hooks), Impulse tells the agent when subagents share a checkout, and stops an edit that would overwrite another's. Or have the agent start tasks instead, as the next section describes.

### Have agents start tasks instead of subagents

When you ask an agent to split work up ("do these in parallel", "use subagents"), it reaches for its own subagents: they run inside its session, where you can't watch, steer or review them one by one. An agent can start [Impulse tasks](tasks.md#tasks-agents-start) instead: each piece gets its own branch and folder, its own workspace in the sidebar, and its own agent working on a brief, which you can follow, talk to, review and finish like any task. Agents don't know to do this, so tell them, in the instructions they read at the start of every session:

| Agent       | Instructions file                                                                                                                     |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code | `CLAUDE.md` in the repository, or `~/.claude/CLAUDE.md` for every project. For one session only: `claude --append-system-prompt "…"`. |
| Codex       | `AGENTS.md` in the repository, or `~/.codex/AGENTS.md`                                                                                |
| opencode    | `AGENTS.md` in the repository, or `~/.config/opencode/AGENTS.md`                                                                      |
| Gemini CLI  | `GEMINI.md` in the repository, or `~/.gemini/GEMINI.md`                                                                               |
| Antigravity | `GEMINI.md` or `AGENTS.md` in the repository, or `~/.gemini/config/rules/`                                                            |
| Others      | Most read `AGENTS.md`; see your agent's documentation.                                                                                |

Something like this works for any of them; adjust it to how you like to work:

```markdown
## Parallel work in Impulse

When you run in Impulse (its MCP tools are available, or `$IMPULSE_SOCKET` is set) and I ask for work to be done in parallel or by subagents:

- Give each independent piece of work that changes files its own Impulse task instead of a subagent, with an agent working on a brief: `create_task` with `agent` set to `claude`, or `impulse tasks new "<title>" --agent claude --brief-file <file>` from the shell.
- Write each brief so it stands on its own, because the task's agent starts fresh and knows nothing of this conversation: the goal, the files and areas the task owns, what it must leave alone, and how to check the work.
- Run `list_tasks` first, and split the work by area, so tasks don't change the same files as each other or as work already under way.
- Keep subagents for work that only reads: searching, reviewing, planning.
- Impulse may ask me before it makes each task. If I decline one, do that piece yourself or ask me how to go on.
- Don't merge tasks yourself. Wait for them with `wait_for_task`, see what each changed with `get_task`, and report back; `finish_task` lands one, which still waits for me.

Outside Impulse, give subagents that edit files their own worktree (`isolation: "worktree"`).
```

"When you run in Impulse" keeps the instructions harmless in a repository others work in without Impulse, and the last line gives those agents something to do instead. Change `claude` to the agent you want the tasks to run (`codex`, `opencode`, …); you can still pick another on the New Task sheet.

What happens next is up to your settings ([Settings](#settings) above): each request opens New Task for you to change or cancel unless `agent_task_creation` lets agents start tasks in trusted projects, and requests past `agent_task_limit` (4 open tasks per repository) are refused until you finish or archive one. A task started this way can't start further tasks without asking you, whatever the setting. Agents without [Impulse's MCP server](#impulses-mcp-server) use the `impulse tasks` commands instead, which work from any shell the agent runs in its terminal.

## Messages between agents

An agent can send a message to the agent in another task, or in the main checkout, and read its reply: follow-up work for a task's agent after reviewing its branch, a question for the agent coordinating from the main checkout, a "your API changed, here's what broke" from one task to another. From a shell it's `impulse tasks send`; with [Impulse's MCP server](#impulses-mcp-server) it's `send_to_task` and `get_task_reply`.

```
impulse tasks send fix-elevation "Also convert the trail lengths in src/lib/units.ts"
impulse tasks send --main --wait "fix-elevation is ready for review. Anything else before I finish?"
impulse tasks reply fix-elevation
```

### Who gets it

- **A task** by its folder or branch, as `impulse tasks` lists them. **The main checkout** by its listed name (the repository folder's) or `--main` (send_to_task's `main`). A name that's both a task's and the main checkout's is refused: use `--main`, or the task's branch.
- **The one agent running there.** With none, the message is refused ("no agent is running"): Impulse never types a message into a plain shell. With more than one, it's refused too, naming them and their terminals' ids; pick one with `--pane <id>` (send_to_task's `pane`). `impulse tasks show` (get_task) lists each agent's terminal id.
- **Another repository's agents** by the absolute path of the workspace's folder, or with `--repo <path>` (send_to_task's `repository`) naming the repository by any of its checkouts, so one agent can coordinate tasks across several repositories. You're asked about each workspace a message goes to, as for the sender's own repository.
- Never the sender's own terminal.

### Asking first

A message makes another agent act, and run commands, so Impulse asks you first unless you opt in. By default (`agent_request_prompts = "inbox"`), requests queue under **Needs You** in the [Agents menu](#the-agents-menu) and **Needs Your Action** in Agent Activity, with a non-blocking top-right toast (none if you're already looking at the request there) instead of popping a modal dialog mid-keystroke; multiple concurrent messages queue cleanly, and you can 1-click **Send**, **Decline**, or click **Review…** to read the full message and optionally check **Allow further messages from … to … until Impulse quits** (valid until quit, or until that agent exits or starts a new session). Setting `agent_request_prompts` to `modal` shows immediate confirmation dialogs one at a time as before. Settings ▸ Terminal ▸ Agents ▸ **When an agent sends another agent a message** (`agent_task_messages`):

| Value              | What happens                                                                                                                                                                                              |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ask` (default)    | Impulse asks, unless you allowed that sender's messages to that workspace until Impulse quits.                                                                                                            |
| `trusted_projects` | Messages go without asking when the repository is trusted and so are its project settings, and the sender works in that same repository: a message from another repository is asked about, as with `ask`. |
| `always`           | Allow all messages across any task or repository without asking, bypassing trust and cross-repository checks and the 5-message prompt cap. A silent per-turn safety limit refuses back to the sending agent past 50 messages to the same workspace in one turn without interrupting you. |
| `off`              | Agents can't send messages; the MCP server doesn't offer `send_to_task` or `get_task_reply`.                                                                                                              |

Under `ask` and `trusted_projects`, after 5 messages from one terminal to one workspace since its user last pressed Return in it, Impulse asks again: two agents can't keep each other going on their own (a state an agent reports itself doesn't count). Under `always`, `WaitGraph` deadlock detection, the 6 consecutive Stop-hook cap, the 16 KB / control-character limit, sender framing, draft protection and the silent 50-message per-turn circuit-breaker still apply. A message still waiting when you turn messages `off`, or, when it went without asking because the repository was trusted, when you restrict the repository, isn't delivered (queued messages under `always` are only revoked if you switch the setting to `off`).

### How it arrives

Every message starts with a line the receiving agent reads, so it isn't mistaken for you: "Message from Claude Code in workspace fix-login (a task of trailhead), sent through Impulse:", then the message, then a line saying its reply goes back to the sender.

A Pi started with a first prompt, as New Task starts it with the task's brief, gets no message until that prompt has started: Pi drops its first prompt if a message reaches it first, and an extension can hold that prompt back for a while (a question at start-up, MCP servers starting). Messages wait while a dialog is up before Pi's first turn, and up to a minute after Pi starts or that dialog is answered. An Oh My Pi started with a first prompt waits the same way, for up to a minute.

| Agent                         | Working                                                                                                                                      | Idle                               |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------- |
| Pi (with Impulse's extension) | Pi's own queue: after what it's doing, or with `--now` as soon as its current tool calls finish (steering). Pi shows a note that it came.    | Pi starts a turn with it.          |
| Oh My Pi (with the extension) | As Pi, in omp's own queue (follow-up, or steering with `--now`). omp shows a note that it came.                                              | omp starts a turn with it.         |
| opencode (with the plugin)    | Queued in the session the terminal shows, or steering it with `--now`. opencode shows a toast.                                               | The session starts a turn with it. |
| Claude Code (with hooks)      | When its turn ends: Impulse's Stop hook hands it over and Claude Code carries on with it (shown as Stop hook feedback). `--now` is the same. | Typed into its prompt.             |
| Codex (with the Stop hook)    | As Claude Code. Without the hook (install it from Agent Integration, then trust it in Codex's `/hooks`), typed in once the turn ends.        | Typed into its prompt.             |
| Antigravity (with hooks)      | As Claude Code: its Stop hook hands it over and Antigravity carries on with it. Its reply is the last response in its transcript.            | Typed into its prompt.             |
| Any other agent               | Typed in once the turn ends.                                                                                                                 | Typed into its prompt.             |

Typing is a paste and Return, and only into an agent that's idle or finished: never while it's working or waiting for you (a permission question, which the Return would answer), and never over text you've typed into its prompt and not sent. The Return is added only when the agent itself reported the end of its turn (through Impulse's hooks or `impulse status`); when Impulse only guessed it from silence, the message is pasted for you to send, since a question no hook announced may be open. Then the message waits, and the status bar under the agent's terminal shows **Message waiting · Insert**: send or clear what you typed and it goes in, or click Insert to add it after your text, for you to send. Without hooks, Impulse tells a turn's end only as well as it can tell the agent's state.

Impulse's own notes — [when a task finishes a turn silently, fails, pauses on a permission prompt, reaches Ready to finish, answers a non-blocking message, or is archived](tasks.md#the-agent-hears-when-a-task-is-archived) — arrive the same way. They start with "Note from Impulse", need no reply, and remain visible in [Agent Activity](#agent-activity) until you [clear](#clear-messages) them. Turn automatic hook-driven lifecycle notes off with `agent_task_notifications = "off"`.

### The reply

The reply is what the agent says last in the first turn that ends after the message reached it. `send --wait` (send_to_task's `wait`) waits for it; otherwise `impulse tasks reply <task>` (get_task_reply) gives the reply to the last message you sent that workspace, or says it hasn't come and how far the message got (waiting for you to allow it, queued and why, delivered), and with `--wait` waits for it. Messages themselves last only while Impulse runs, but the last reply each workspace gave each other workspace is saved in the repository's `.git/impulse/replies.json`: after a restart, `reply` gives that one, saying where it came from, so a report written just before Impulse quit isn't lost. A message still unanswered when Impulse quits gets no reply. A turn stopped with Esc, or ended by an error, gives a reply saying so. An agent whose hooks don't report what it said (one without hooks, or Codex with only its notify program) gives no text: the reply says its turn ended, and its terminal shows what it said.

While a message to a workspace waits for you, is queued, or is delivered but not answered, `impulse tasks wait` (wait_for_task) counts that workspace as busy.

Messages and replies are kept in memory while Impulse runs: they don't survive quitting it, and only the last 500 finished messages are kept. [Clearing them](#clear-messages) only hides them from you.

### Agents waiting on each other

A call that waits (`send --wait`, `tasks wait`, `reply --wait`) holds up its agent's turn, and a busy agent only gets a message when its turn ends. So if two agents each waited for the other, neither would ever answer. Impulse keeps track of who waits on whom, and a call that would close such a circle (directly, or through other agents) doesn't wait: `send --wait` still sends, and like `tasks wait` and `reply --wait` it answers at once that the other agent is waiting for your reply, so finish your turn and read its answer afterwards with `impulse tasks reply`.

### Not used yet

Claude Code's [channels](https://code.claude.com/docs/en/channels) would deliver to an idle Claude Code without typing, but they need Claude Code started with `--channels` (and aren't available everywhere), so Impulse types into an idle Claude Code instead. An `asyncRewake` hook can also wake an idle Claude Code, but it arrives as a reminder rather than a prompt, and Claude Code stops it at the hook's timeout, so Impulse doesn't use it.

## Troubleshooting

- **The agent isn't recognized.** Check that it's one of the [supported agents](#supported-agents) and that your shell is bash, zsh or fish with shell integration working. Agents launched through an unusual wrapper may not be recognized from the process; install [hooks](#agent-hooks) (Claude Code, Codex, opencode, Pi, Oh My Pi, Antigravity) or call `impulse status` from your wrapper.
- **The state is wrong or late.** Without hooks, Impulse guesses from output. Install hooks for Claude Code, Codex, opencode, Pi, Oh My Pi or Antigravity, then restart the agent.
- **No desktop notifications.** They're only shown when Impulse is in the background, and macOS must allow notifications for Impulse (System Settings ▸ Notifications). On Linux, Impulse sends them with `notify-send` (from libnotify), which must be installed.
- **Review Last Agent Turn finds nothing.** Turns are only recorded in a git repository, and after a restart they come back only for terminals restored with the session.
- **The hooks sheet shows an error.** The settings file isn't the JSON object Impulse expects (for example, a syntax error), Codex already has a `notify` program, Impulse's own `notify` line can't be found to remove, opencode's `plugins/impulse` folder holds a file that isn't Impulse's, or Antigravity's `hooks.json` or `mcp_config.json` already has an `impulse` entry that isn't Impulse's. Fix the file, then open the sheet again.

## Related

- [Tasks](tasks.md): one worktree per agent, so agents work in parallel
- [Review](review.md): the Review surface, comments and sending them to agents
- [Terminal](terminal.md): shell integration, command blocks and the input bar
- [Command-line tool](cli.md): `impulse hook`, `status`, `notify`, `checkpoint`, `review` and `mcp`
- [Workspaces and tabs](workspaces-and-tabs.md): session restore
- [Keyboard shortcuts](keyboard-shortcuts.md)
