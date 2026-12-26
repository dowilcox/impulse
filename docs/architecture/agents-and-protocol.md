# Agents, Control Socket, MCP & CLI Architecture

## `impulse-protocol` & `impulse-cli`

- **`impulse-protocol`** defines the Unix control-socket wire protocol (backwards-compatible with prior Impulse versions), the socket client, `mcp/` (`McpServer`, tool catalog, stateless `2026-07-28` `server/discover`), and `agent_tools/` typed responses (`TaskListing`, `hook_reply`, `problems`, `blocks`, `comments`, `turns`, `workspaces`, `project`).
- **`impulse-cli`** (`impulse` binary, bundled in `Contents/Resources/bin` on macOS and beside `impulse-app` on Linux) depends only on `impulse-protocol` + `tempfile` to stay fast and lightweight. Subcommands: `open`, `edit` (blocks until closed), `review`, `split`, `tab`, `notify`, `status`, `checkpoint`, `tasks`, `turns`, `comments`, `problems`, `blocks`, `unsaved`, `project`, `workspaces`, `editor`, `hook`, `mcp`.

## Control Socket Security

- `impulse-app/src/control/server.rs` hosts one control socket per instance (`$XDG_RUNTIME_DIR` on Linux, data directory on macOS; `0600` permissions, peer UID checked).
- Every terminal receives `IMPULSE_SOCKET`, `IMPULSE_PANE_TOKEN`, and `IMPULSE_CLI` (`control::server::terminal_env`).
- Requests that start processes, mutate files/tasks/workspaces, or read pane blocks/editor state require the caller to be the pane's shell or a descendant (`control::server::descends` via `SO_PEERCRED` on Linux or `LOCAL_PEERPID` on macOS). Cross-repo `--repo` / path targeting (`control::commands::elsewhere`) likewise requires a descendant caller.

## Agent Tracking & State Machine

- Each `TerminalView` owns an `AgentTracker` (`agents/tracker.rs`) combining foreground-process detection (`agents/process.rs`) with `impulse hook` events (`impulse_kit::agents::hook_events`) to drive `AgentStateMachine`.
- `impulse_kit::agents::counts::AgentCounts` computes unified attention counts (blocked agents, pending requests, Finish-ready tasks, messages held behind drafts) for the titlebar Agents button, Activity Rail badge, Agent Activity view, sidebar, and Dock/Launcher badge.
- Text containing Return is never injected into a `NeedsInput` terminal (`TerminalView::asks_something` / `paste_into_program`) so interactive selection prompts cannot be accidentally confirmed.
- Turn checkpoints live under `refs/impulse/checkpoints/` (`agents/checkpoints.rs`), pruned every `TURNS_PER_PRUNE` turns while always preserving each terminal's latest checkpoint.

## Hook, Plugin & Extension Integrations

Installed via `agents/integration.rs` over `impulse_kit::agents::{hook_installer, mcp_installer}`:

- **Claude Code:** `claude mcp add-json` (never edits `~/.claude.json`), hooks in `~/.claude/settings.json` including `PermissionRequest`, `SessionEnd`, `SubagentStart`, and `SubagentStop`. Subagent worktrees surface in the sidebar (`Workbench::follow_subagent_worktrees`), and concurrent edits to the same file are denied once via `Subagents::before_edit` + `hook_reply::deny`.
- **Codex:** MCP table and `[[hooks.Stop]]` entry in Codex's `config.toml`.
- **opencode:** Plugin directory copied from `impulse-kit/resources/agents/opencode-plugin/` (`rpc.js`, `server.js`, `tui.js`), long-polling `impulse hook opencode inbox` and reporting subagents through `hook_events::subagent_event`.
- **Pi & Oh My Pi (`omp`):** Single extension file `impulse-kit/resources/agents/pi-extension/impulse.js` (`hook_installer::PI_EXTENSION`) installed in Pi's or omp's `extensions/` folder. Detects omp via `isOhMyPi`, registers `impulse_<tool>` wrappers around `impulse mcp`, long-polls inbox, and answers Pi `project_trust` from `WorkspaceTrust::verdict`. Nested Pi invocations (`IMPULSE_PI_PID`) stay silent.
- **Antigravity (`agy`):** Global hooks in `~/.gemini/config/hooks.json` (`hook_installer::AGY_HOOKS_FILE`) and MCP entry in `~/.gemini/config/mcp_config.json` (`mcp_installer::AGY_MCP_FILE`, without `env` so `sh -c` inherits pane env). `impulse hook agy` always prints a strict JSON object (`{}` for no-op), queues `PostToolUse` notes in `AgentTracker::pending_hook_notes` for the next `PreInvocation`, maps `invoke_subagent` conversations via `agents/hooks::agy_subagent`, and reads replies from transcript `PLANNER_RESPONSE` entries (`args::agy_transcript_reply`). Worktree tasks pass `--add-dir <common-git-dir>`.

## Inter-Agent Messaging & Lifecycle Notifications

- Implemented in `impulse-app/src/agents/messages/` (`mod.rs`, `workbench.rs`) over `impulse_kit::agents::{task_messages, event_log}`.
- `Mailbox` tracks in-memory message states (`State::Delivered` preserved up to `KEEP_FINISHED`); answered replies also persist in `.git/impulse/replies.json` (`SavedReply`) so `tasks reply` works across restarts, while `cleared_replies` hides cleared items in the UI without deleting them.
- `WaitGraph::start` prevents wait cycles across `send --wait`, `tasks wait`, and `reply --wait`. Follower subscriptions (`subscribe_task` / `impulse tasks subscribe`) are cycle-checked by `would_create_follower_cycle` over `followers ∪ WaitGraph` with per-follower `FollowerEventMask` and `TurnOrigin` loop-prevention guards.
- Delivery (`agents/messages::pump`): Pi/opencode pull via long-poll inbox (`--ack` on next poll), Claude Code/Codex receive via `Stop` hook `hook_reply::block`, Antigravity via `hook_reply::agy_continue`, and idle/other agents receive typed input via `typing()` protected by `DraftGuard`.
- `AgentEventLog` (500-event ring) backs `poll_agent_events` (`impulse tasks events [--follow]`); `wait_for_task` uses a 20s `starting_until` startup grace window plus event-driven channel wakeups that exit early on `NeedsInput`.

## Tasks & Project Config

- Worktree tasks live at `<repo>.worktrees/<branch>` (`impulse_kit::git::worktree_tasks`), tracked in `.git/impulse/tasks.json` (`TaskRegistry::reconcile` also adopts `<repo>/.claude/worktrees/<name>`). Ended tasks record their outcome in `.git/impulse/ended-tasks.json`.
- Archiving (`tasks/cleanup.rs`) snapshots uncommitted work, refuses nested git repositories, and revokes folder trust. Landing (`tasks/finish.rs`) uses `impulse_git::landing::merge_and_push` in a throwaway worktree without touching the main checkout.
- Project config loads `<main-checkout>/.impulse/project.toml` overlaid with `.git/impulse/project.toml` (`impulse_kit::project::config`), gated by content-digest `ProjectTrust` in `project-trust.json`.
