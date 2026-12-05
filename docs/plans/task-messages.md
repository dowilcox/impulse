# Let agents send messages to another task's running agent (or the main checkout's)

## Goal

Today an agent in one Impulse workspace can start a task (`impulse tasks new` / `create_task`), wait for it (`tasks wait`), inspect it (`tasks show`) and finish or archive it. It can't talk to the agent already running in that task. When the coordinating agent reviews a task's work and wants follow-up changes, the user has to copy the instructions into the other pane by hand, then copy the reply back.

Add a way to send a message to a task's running agent and read its reply:

- CLI:
  - `impulse tasks send <task> [--now] [--wait [--timeout <s>]] (<message…> | --file <path> | -)` delivers a message to the task's agent. It prints the message's id and how it went: delivered, queued (and why), or declined. With `--wait` it waits for the reply and prints it.
  - `impulse tasks reply <task> [--json]` prints the agent's reply to the last message this caller sent it. If that message hasn't been answered yet, it says so instead of returning older text.
- MCP: tools `send_to_task` (with an optional `wait` and `timeout`) and `get_task_reply`, offered through `impulse mcp`, which behave the same as the CLI. Settings can turn them off like the other tools (`agent_hooks::disabled_mcp_tools`).
- `tasks wait` keeps working as it does now, with one change: a message sent to the task that hasn't been answered counts as work. The flow is send, then wait, then reply, or `send --wait` in one step.

## Messages and replies

The send → wait → reply flow only works if every step knows which message it's about. Today `wait_for_task` (`impulse-app/src/agent_tasks.rs`) checks once, right away, whether an agent is working, and returns at once if none is. Right after a send that is usually the case: the user hasn't approved it yet, it's queued, or the agent hasn't started its turn. So `wait` would return straight away and `reply` would return the previous turn's text.

- Each message gets an id when it's sent. Impulse keeps, per receiving pane, the messages sent to it and their state: waiting for approval, queued, delivered, answered or failed.
- **The reply to a message** is the agent's text at the end of the first turn that ends after the message was delivered. A turn stopped with Esc or ended by an error gives a reply that says so, not text.
- `tasks wait` treats a task as busy while any message to it is waiting for approval, queued, or delivered but not yet answered, as well as when its agent is working.
- `tasks reply` returns the reply to the last message the caller sent, identified the same way `tasks new` identifies its caller. If it hasn't been answered yet, it says so. `--json` includes the message id, its state, and the reply.
- Replies are kept in memory for the life of the app. Say in the docs that they don't survive a restart.

## Naming the target, the main checkout included

The target is named as `tasks` / `list_tasks` show it, and the repository's main checkout can be a target too. A task's agent may need to ask the coordinating agent in the main checkout something, not only the other way round.

- **The main checkout's name:** the `name` that `list_tasks` already gives the workspace marked `isMainCheckout` (the repository folder's name, for example `impulse`). `tasks send impulse …` reaches the agent in the main checkout.
- **`--main` (MCP: `main: true`)** always means the main checkout, whatever it's called. If a task has the same name as the main checkout, a bare name is refused as ambiguous and the error says to use `--main` or the task's branch.
- Everything else here applies to the main checkout as to any task: the same pane rule, policy, header and replies. `tasks wait` and `tasks reply` take the same names and `--main`.
- Update `tasks --help`, the tool descriptions and the docs to say that the main checkout is reachable and how it's named.

## Which pane gets the message

A task (or the main checkout) can have several terminals and several agents (`agents_in_folder` returns a list).

- Exactly one agent in the task's folder: that one.
- None: refuse with "<task>: no agent is running" and never type into a plain shell.
- More than one: refuse, name the agents and their panes, and take a `--pane <id>` (MCP: `pane`) to choose. The ids come from what `tasks show` / `get_task` list.

## Safety

A message makes another agent act, and that agent may run shell commands. Treat sending like `create_task`:

- **Policy:** decide with `task_requests::decide` and a new setting next to `agent_task_creation`, for example `agent_task_messages` (`ask` / `trusted_projects` / `off`, default `ask`). It needs a `settings!` line and a `settings::catalog()` item like the other settings.
- **Asking:** the prompt names the sending workspace, the receiving task and the message (scrollable). It offers "Allow further messages from <sender> to <task> until Impulse quits", which lasts per sending pane and receiving task for the app run.
- **Same repository only:** the sender and the task share a common git directory. Task names are the ones `tasks` / `list_tasks` show. A pane can't send to itself.
- **Loops:** even when allowed for the session, at most a few messages (say 5) from one pane to one task per turn of the sender, then ask again. This stops two agents bouncing messages back and forth unattended.
- **No waiting in a circle:** a waiting call blocks its agent's turn, and a message to a busy agent is only delivered when that turn ends, so two agents that wait on each other would both hang until their timeouts. Impulse keeps a graph of who is waiting on whom: an edge from the caller's pane to the target's pane for each `send --wait`, `tasks wait` / `wait_for_task` and `tasks reply` that waits, removed when the call answers, times out or its caller hangs up. Before a call starts waiting, Impulse follows the edges from the target. If they lead back to the caller, directly (A waits on B, B asks to wait on A) or through others (A → B → C → A), the call doesn't wait:
  - a `send --wait` still sends the message, without waiting, and its answer says why: "<target> is waiting for your reply. The message is sent; finish your turn so your reply reaches it, then read the answer with `tasks reply`";
  - a `tasks wait` or a waiting `reply` returns straight away with the same explanation.

  Check this in the same place the edges are kept, so two calls starting at once can't both get through.

- **Size:** reuse `BRIEF_LIMIT` (`impulse-protocol/src/control.rs`, 16 KiB), and strip control characters as `agent_send::paste_bytes` does.
- **The sender is named to the model, not only to the person.** Pi's `sendUserMessage` "appears as if typed by the user", so every delivered message starts with a header the model reads, for example "Message from the agent in workspace <name> (task <task>), sent through Impulse:". The receiving pane also shows a visible note where the agent allows one (Pi's `ctx.ui.notify`). Otherwise the model takes another agent's instructions as the user's.

## The inbox: how messages reach an extension

The control socket answers each request with one response line, sometimes much later (`tasks wait`, `edit`). It has no streaming mode, so the inbox is a long poll in that same pattern, not a long-lived stream:

- `impulse hook <agent> inbox [--ack <id>]` holds its request until a message for this pane is ready (or a timeout of a few minutes passes, after which it answers "nothing"). It prints the message as one line of JSON (`id`, `text` with the header, `mode`: `followUp` or `steer`, `sender`) and exits.
- The extension delivers the message, then calls the inbox again with `--ack <id>`. Impulse marks a message delivered only on that ack. A message handed out but never acknowledged (the child died, Pi quit) goes back in the queue.
- The pane is known the same way as for the other hook calls (`IMPULSE_PANE_TOKEN`, and the caller must descend from the pane's shell, `control_server::descends`). No new socket or port.
- If Impulse restarts, the next call simply reconnects.

## How each agent receives a message

Delivery uses each agent's own extension or hook API where it has one, and falls back to typing into the terminal otherwise. Read each agent's current docs for the installed version; don't rely on the summaries here.

### Pi: through Impulse's own pi extension

Impulse installs `~/.pi/agent/extensions/impulse.js`, which today only reports events. Add the inbox next to them:

- **Running the inbox:** start the inbox loop in `session_start` (which also fires for `/new`, resume and fork) and stop it in `session_shutdown`. A nested Pi (`nested`, from `IMPULSE_PI_PID`) runs no inbox.
- **Delivering:** for each message, call `pi.sendUserMessage(text, { deliverAs })`, always with `deliverAs`:
  - `"followUp"` by default: delivered when Pi has no more tool calls;
  - `"steer"` with `--now`: delivered after the current tool calls, before Pi's next request to the model.

  Never check whether Pi is idle and then leave out `deliverAs`. The docs say a message sent while Pi is busy without `deliverAs` "is rejected and Pi reports an extension error", and Pi can start a turn between the check and the send. When Pi is idle, the message is sent right away and starts a turn either way.

- **Showing the sender:** call `ctx.ui.notify` (keep the latest `ctx` from `session_start`) with a line naming the sender, when `ctx.hasUI`.
- **The reply:** `agent_end` carries the run's `messages` (the extension already reads them in `failure()`), and `agent_settled` doesn't. Keep the last assistant message's text from `agent_end`, then on `agent_settled`, the event that means Pi won't keep running on its own, send it to Impulse with the `Stop` event (`last_assistant_message`). When the run was aborted or failed, the existing `Interrupted` / `StopFailure` events say so, and that becomes the reply.
- **Pi docs:** `extensions.md` in the installed package, currently `~/.pi/agent/install/releases/1.8.0/node_modules/@earendil-works/pi-coding-agent/docs/`. Read `pi.sendUserMessage` and `deliverAs`, the `input` event (`event.source` is `"extension"` for injected messages), and the run lifecycle with `agent_end` / `agent_settled`.

### Claude Code: through its hooks

Impulse already installs Claude Code hooks (`hook_installer::CLAUDE_HOOKS`, including `Stop`) and answers them (`agent_hooks.rs`, `impulse_protocol::agent_tools::hook_reply`).

- **Busy (the default followUp):** when Claude Code's turn reaches `Stop` and a message is queued for the pane, the Stop hook's reply is `{"decision": "block", "reason": <message with header>}`. Claude keeps working with the reason as its next instructions. The message counts as delivered then, and its reply is the `last_assistant_message` of the next Stop. Respect the Stop input's `stop_hook_active`, and remember that Claude Code overrides a block after 8 continuations in a row with no tool call in between (`CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`). When a block can't be used, fall back to typing.
- **`--now`:** Claude Code has no supported way to put a user instruction in mid-turn. PostToolUse `additionalContext` arrives as a system reminder, capped at 10,000 characters, and the docs advise facts rather than orders. Treat `--now` like followUp for Claude Code and say so in the send's answer.
- **Idle:** spike an `asyncRewake` command hook. It runs in the background, and when it exits with code 2 its output wakes Claude, even in an idle session, as a system reminder. If the hook can wait on the inbox long enough and Claude acts on the reminder reliably, it is Claude Code's idle inbox. If not, type the message (below). Write down what the spike found either way.
- **Not channels for now:** `notifications/claude/channel` is a research preview. It needs `--channels` at launch, an allowlisted plugin or `--dangerously-load-development-channels`, the organization's setting on Team and Enterprise plans, and doesn't work on Bedrock or Vertex. Mention it as a possible later route.
- **The reply:** the Stop hook input's `last_assistant_message`, which `args.rs` already reads for `StopFailure` and `SubagentStop`. Read it for `Stop` too.
- Docs: `https://code.claude.com/docs/en/hooks.md` (Stop decision control, Stop input, `asyncRewake`) and `channels-reference.md`.

### opencode: through Impulse's plugin

Impulse ships an opencode plugin (`impulse-kit/resources/agents/opencode-plugin/`, `server.js` and `tui.js`). Find opencode's supported way for a plugin to send a prompt to a session, and deliver through it, the busy and idle cases as for Pi. One opencode server is shared by several panes, so the message has to reach the session the receiving pane owns. The plugin already tracks which pane owns each session (`shared.owners`). The reply comes from the turn-end event the plugin already reports (`last_assistant_message`).

### Codex

Impulse installs only Codex's `notify` program (`hook_installer::CODEX_NOTIFY`). It reports the end of each turn, and `args.rs` already reads its `last-assistant-message`, which gives the reply. Check whether the installed Codex (0.145) has hooks that can continue a turn or take a message. If it does, use them and add them to the Agent Integration installer. If not, Codex uses typing.

### Typing fallback (any other agent, and where the above can't be used)

Build on `agent_send.rs`. `TerminalView::send_to_agent` already queues text while the agent is Working or NeedsInput (`AgentTracker::pending_text`) and pastes it when the turn ends, and `paste_into_program(text, true)` pastes and then presses Return.

- Type only while the agent's state is **Idle or Done**, never NeedsInput: there a paste plus Return would answer a permission dialog. Otherwise queue the message and deliver it when the state changes.
- Type as a bracketed paste (`paste_bytes`), then Return.
- **Never type over the user's text.** Every key the user types into an agent goes through `TerminalView::agent_key` (`AgentEvent::Keystroke` / `Submit`). Track whether keys were typed since the agent's last turn ended with no submit after them. If so, keep the message queued, tell the sender it's waiting for the user's draft, and show it in the pane's toolbelt so the user can send it.
- Messages queued this way stay separate from the user's own `pending_text`: they're submitted, which the user's are not.

## Leave alone

- How `create_task`, `finish_task` and `archive_task` behave today.
- The existing Pi hook events and Claude Code hooks. Add the inbox and the Stop reply next to them. The only change to the Stop reply is a block when a message is queued.
- Users' own Pi extensions, Claude Code hooks and opencode plugins. Only Impulse's own files change, and Impulse replaces them as a whole, as it does now.

## How to check it

1. **Pi, busy:** start a task with Pi working on a long-running brief. From another workspace, run `impulse tasks send <task> "After this, also add a comment to README.md"`. Confirm:
   - the approval prompt appears;
   - the pane shows where the message came from, and the model's transcript has the header;
   - Pi takes the message after its current work;
   - `impulse tasks wait` run right after the send (before approving, too) waits instead of returning at once;
   - `impulse tasks reply` returns the answer to this message, not the turn before it.
2. **Steer:** repeat with `--now`, and check that the message arrives before Pi's next request to the model.
3. **Pi, idle:** send to an idle Pi. It starts a turn right away.
4. **Losing a message:** kill the inbox child after Impulse hands it a message but before the ack. The message is delivered again, once.
5. **Claude Code, busy:** send while Claude Code is working. It continues through the Stop hook without typing, and `reply` returns the next Stop's `last_assistant_message`.
6. **Claude Code, idle:** through `asyncRewake` if the spike worked, otherwise typing. With typing, test the case where the user has half-typed text in the pane (the message waits and the sender is told), and the case where the agent is waiting for a permission answer (nothing is typed).
7. **opencode** and **Codex:** the same busy and idle sends, through their own mechanism or typing.
8. **send --wait** and **MCP:** `send_to_task` with `wait`, and `get_task_reply`, through `impulse mcp`.
9. **Errors:** a task with no agent running, a task with two agents (and with `--pane`), a task in another repository, sending to yourself, a bare name shared by a task and the main checkout, an over-long message, `agent_task_messages` set to `off`. Each gives a clear error.
10. **Loops:** with "allow until Impulse quits", two agents sending back and forth hit the per-turn cap and are asked again.
11. **Deadlock:** task A runs `send --wait` to task B, and B, while answering, runs `send --wait` back to A. B's send doesn't wait: its message is queued, its answer explains why, and B finishes its turn. A then gets B's reply, and B's message reaches A. Repeat with three tasks in a ring (A → B → C → A), and with `tasks wait` in place of `send --wait`.
12. **Main checkout:** a task's agent sends to the main checkout's agent by its listed name and with `--main`, and reads the reply. A task with the same name as the main checkout makes the bare name ambiguous, and the error says so.
13. **Smoke:** add a scenario to `scripts/smoke/scenarios.py` that drives the inbox with the stand-in Pi (`scripts/smoke/pi-agent.mjs`): send, ack, the reply, and a redelivery. Add unit tests for the policy (`task_requests::decide` with the new setting), message states and the half-typed guard.
14. **Docs:** `impulse --help`, the MCP tool descriptions, Impulse's documentation for task coordination, `CHANGELOG.md`, and `AGENTS.md` (the architecture tree and Key patterns: the new tools, the inbox, the setting, the Stop reply).

## As built: where it differs from this plan

- **Codex has hooks.** Codex 0.145 reads `[[hooks.Stop]]` / `[[hooks.Stop.hooks]]` (`type = "command"`) from `config.toml` (checked with `codex doctor` on an isolated `CODEX_HOME`); the Stop hook's input carries `last_assistant_message` and `stop_hook_active`, and it continues a turn with `{"decision":"block","reason":…}`, as Claude Code's does. Codex runs a hook only after the user trusts it in `/hooks`. So Codex is delivered to like Claude Code: Agent Integration adds the Stop hook beside the `notify` program (alone where the user has their own `notify`), and a Codex with only an older Impulse's `notify` reads as out of date. Once a pane has sent a Codex `Stop`, its `notify` turn ends are ignored so a turn isn't answered twice. Without the hook, Codex falls back to typing, and its replies have no text unless `notify` gave it.
- **Claude Code and Codex when idle type.** The `asyncRewake` spike was done from the hooks documentation only, not in a live session: a background hook whose exit 2 wakes even an idle Claude, with its stderr shown as a system reminder, and the hook's timeout (600 s by default) enforced. It would need a hook process kept running for the whole session, restarted at each timeout, and the message would reach Claude as a reminder rather than a prompt, which the hooks documentation says to use for facts rather than instructions. So it isn't used; an idle Claude Code gets the message typed. Channels stay a possible later route (they need `--channels` at launch).
- **Stop blocks are capped at 6 in a row**, below Claude Code's own 8, and the count resets on PostToolUse or UserPromptSubmit; past the cap the messages wait for the next turn's end or for typing. A turn stopped with Esc while a message is delivered (a second UserPromptSubmit with no Stop between) answers it as interrupted.
- **opencode** delivers with `session.prompt({sessionID, text, delivery: "steer" | "queue"})` from `tui.js` (the half that knows its pane), to the session the terminal shows, and reads the reply with the session's message list at `session.execution.succeeded`, which carries no text. These shapes come from reading opencode 2.2.5's code, not from a live run; the smoke scenario drives a stand-in.
- **The draft guard's toolbelt item** is a "Message waiting · Insert" pill: Insert pastes the waiting messages after the user's draft without pressing Return, so the user sends them.
- **Agents without hooks** answer at the end of the turn the state machine sees, with no text: the reply says the turn ended and the terminal shows what was said.
- **`tasks show` / `get_task`** lists each agent's terminal id, for `--pane`.
- **The inbox** waits 240 s per call. After an inbox call from a pane, typing into it waits 20 s for the next call, so a busy extension's messages aren't typed instead.

## When you're done, report

- what you built;
- which agents get delivery through their own mechanism (busy and idle separately) and which fall back to typing;
- how the wait graph is kept and checked;
- what the `asyncRewake` spike and the Codex check found;
- each check above and its result;
- anything you couldn't verify.
