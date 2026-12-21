# Antigravity (`agy`) integration fixes

Live check and fix plan from running `agy` inside an Impulse task worktree (`agy-integration-plan`, commit `c67800d`). Not user documentation.

## Observed in live testing

1. **SessionStart workspace summary — working.**
   Impulse injected a `SessionStart` system message into the conversation context:
   > `Impulse: you're in the task agy-integration-plan of impulse: a git worktree on branch agy-integration-plan, made from origin/main.`
   > `Other workspaces: impulse (main checkout) — Antigravity working.`
   > `Run \`impulse tasks\` or Impulse's list_tasks tool before merging a branch or making sweeping edits, to see what they're changing.`

2. **MCP pane token isolation — working.**
   - `list_workspaces` listed `agy-integration-plan` as `[yours]` (`terminal c7065551`, `Antigravity: working`), distinct from `impulse` (main checkout, `[shown]`, `terminal 21a88ef7`, `Antigravity: working`).
   - `list_tasks` marked `agy-integration-plan (task) ← you`, confirming pane token isolation from the main checkout's `agy`.

3. **`list_turns` under `--prompt-interactive=` — phantom 294 ms first turn reproduced.**
   Before launching any subagent, `list_turns` reported two turns for a single first prompt:
   - Turn 1: `1797856370407-turn-start` → `1797856370701-turn-end` (**294 ms**, `2026-12-21T12:32:50Z`)
   - Turn 2: `1797856370970-turn-start` (269 ms later, `still working`)

   This shows the phantom first-turn bug is **not** limited to interactive `Return` (`AgentEvent::Submit`): under `--prompt-interactive=`, pre-hook terminal signals (`Output` streak, spinning `Title`, or OSC `9;4` `Progress`) can also transition `Idle -> Working` before `SessionStart` fires, and `SessionStart` then transitions `Working -> Idle` right before `PreInvocation(0)` starts the real turn.

4. **Subagent tracking (`fullyIdle` proto3 omission) — premature turn end.**
   After launching a read-only `research` subagent via `invoke_subagent` and ending the parent turn to wait for its reply, `list_turns` showed:
   - Turn 2 ended at `1797856734926-turn-end` (`2026-12-21T12:38:54Z`, 35 s before the subagent returned at `2026-12-21T12:39:29Z`).
   - Resuming on the subagent's reply started Turn 3 (`1797856770609-turn-start`, `2026-12-21T12:39:30Z`).

   Code inspection confirmed `agy` omits `fullyIdle` when `false` (default proto3 JSON behavior), so `agy_waits_for_subagents` (`== Some("0")`) returns `false` on a mid-subagent `Stop`; see also finding 1 below for why Turn 2 ended at the 300 s mark.

### Additional live-test findings

1. **5-minute `silence_with_hooks` timeout while a subagent is active.**
   Turn 2 ended at `1797856734926` (`12:38:54Z`, exactly 300 s after the parent turn paused at `12:33:54Z`) even while the `research` subagent was actively firing hooks. `apply_hook` (`impulse-app/src/agent_hooks.rs:1325-1356`) returns early for `agy` subagent hooks without refreshing `last_hook` on the parent `AgentStateMachine`, so `AgentStateMachine::next_deadline` (`impulse-kit/src/agents/state_machine.rs:438-440`) still expires after `silence_with_hooks` (300 s). Fixing `fullyIdle` omission alone is not enough when a subagent runs longer than 5 minutes.
2. **`git` fails inside `agy`'s sandbox in Impulse worktrees.**
   Running `git status` in the task worktree failed with `fatal: not a git repository: (null)` because a git worktree's `.git` file points into `<main-repo>/.git/worktrees/<task>`, outside the worktree workspace permitted by `agy`'s sandbox.
3. **`impulse` CLI blocked by `agy`'s sandbox.**
   Running `impulse tasks send` inside the sandbox failed with `impulse: couldn't reach Impulse (is it still running?)` because the sandbox blocks access to `$IMPULSE_SOCKET`. Impulse's MCP tools (`send_to_task`, `list_tasks`, `list_workspaces`, `list_turns`, etc.) worked normally inside the sandbox.
4. **`agy` MCP client 3m0s timeout and missing `NeedsInput` on approval prompts.**
   Calling `wait_for_task` with `timeout_seconds: 180` hit `agy`'s 3-minute MCP client request deadline. Separately, when `agy` pauses for a tool or MCP approval prompt (hiding its input bar), Impulse continues showing `working` because `agy` has no `Notification` hook.

---

## Fix plan

### 1. Phantom first turn (`SessionStart` arriving while `Working`)

#### Root cause
- Unlike Claude Code, Pi, and opencode (which emit `SessionStart` / `start` when the TUI reaches an idle prompt), `agy` creates its conversation lazily as a turn begins — after the user presses Return interactively (`AgentEvent::Submit` in `impulse-app/src/agent_tracker.rs:323-336`) or after pre-hook startup signals (`Output` / `Title` / `Progress`) under `--prompt-interactive=`.
- `impulse-kit/src/agents/hook_events.rs:111` maps `agy`'s `"SessionStart"` to `AgentHook::SessionStarted`.
- `impulse-kit/src/agents/state_machine.rs:252` unconditionally executes:
  ```rust
  AgentHook::SessionStarted => self.transition(AgentState::Idle, now),
  ```
- When `state` is already `Working`, `SessionStart` transitions `Working -> Idle`, closing Turn 1 in `record_turn_boundary` (`impulse-app/src/agent_tracker.rs:684-698`) and flushing `pending_agent_text` (`agent_tracker.rs:709-713`). Moments later, `PreInvocation(0)` (`AgentHook::PromptSubmitted`) transitions `Idle -> Working`, opening Turn 2.

#### Proposed changes
Give `agy`'s lazy conversation start its own `AgentHook` semantics rather than overloading `SessionStarted` (which means "reached idle prompt" for Claude Code, Pi, and opencode):

- **`impulse-kit/src/agents/state_machine.rs`**
  - Add `AgentHook::ConversationStarted` (a conversation started lazily as a turn begins, so it activates hooks and confirms idle if already idle/done without interrupting `Working`).
  - In `AgentStateMachine::apply` (around line 252):
    ```rust
    AgentHook::ConversationStarted => {
        self.state == AgentState::Done && self.transition(AgentState::Idle, now)
    }
    ```
    (`self.hooks_active = true` and `self.last_hook = Some(now)` still run at the top of `AgentEvent::Hook`.)
  - In `AgentStateMachine::handle` (around lines 213-231): mark `self.reported = true` for `AgentHook::ConversationStarted` when the resulting state is `Idle` (or include it in `says`, since `ready_reported()` already gates on `matches!(self.state, AgentState::Idle | AgentState::Done)` — keeping `self.reported` accurate for `agy --resume` idle startup).
- **`impulse-kit/src/agents/hook_events.rs`**
  - In `agy_hook` (line 111): map `"SessionStart"` to `AgentHook::ConversationStarted`.

#### Why this approach over alternatives
- **Better than `!was_hooks_active` in `state_machine.rs`:** Ignoring `SessionStarted` when `!was_hooks_active && state == Working` would leave Claude Code/Pi/opencode stuck in `Working` for `silence_with_hooks` (300 s) if slow boot output tripped `streak_to_work` before their first idle `SessionStart`, and would still split a second lazy conversation in `agy` once `hooks_active` is already `true`.
- **Keep `AgentEvent::Submit` transitioning `Idle | Done -> Working`:** Do not suppress `Submit` when hooks report turn starts — Codex relies on `Submit` (no `PromptSubmitted` hook), and `agent_messages.rs:682` → `agent_send.rs:128` (`paste_into_program`) relies on `Submit` immediately marking an idle agent `Working` to prevent a second queued message from pasting before `PreInvocation(0)` / `UserPromptSubmit` arrives.
- **Note:** If a future `agy` command emits `SessionStart` after Return while staying idle (no `PreInvocation`), `Working` would wait for `silence_with_hooks`; in current `agy`, conversations are created lazily on prompts, so `PreInvocation(0)` follows immediately.

#### Tests to add
- **`impulse-kit/src/agents/hook_events.rs`**
  - Update `antigravity_turns_start_at_the_first_model_call_and_say_how_they_end` (line 545) to expect `AgentHook::ConversationStarted` for `agy` `SessionStart`.
- **`impulse-kit/src/agents/state_machine.rs`**
  - Interactive first prompt: `Submit` (`Idle -> Working`) → `ConversationStarted` 100 ms later (returns `false`, stays `Working`) → `PromptSubmitted` (returns `false`, stays `Working`) → `Stopped` (`Working -> Done`, `ready_reported() == true`).
  - `--prompt-interactive=` with pre-hook heuristics: `Output` streak / spinning `Title` (`Idle -> Working`) → `ConversationStarted` (returns `false`, stays `Working`) → `PromptSubmitted` → `Stopped` (single turn).
  - Idle `--resume` / fast `SessionStart`: from `Idle`, `ConversationStarted` returns `false`, stays `Idle`, sets `ready_reported() == true`; subsequent `PromptSubmitted` transitions `Idle -> Working`.
  - Second lazy conversation after `Done`: `Done` → `Submit` (`Working`) → `ConversationStarted` (stays `Working`) → `PromptSubmitted` → `Stopped`; and `Done` → `ConversationStarted` without `Submit` clears `Done -> Idle`.
  - Regression check: Claude Code `SessionStarted` still transitions `Working -> Idle` (e.g. `/clear` or slow startup).

---

### 2. `fullyIdle` proto3 JSON omission in `agy_waits_for_subagents`

#### Root cause
- `agy` encodes hook payloads with proto3 JSON (`protojson`), which omits scalar fields set to their default value (`false` for `bool`, `0` for integers).
- On a `Stop` hook while background subagents are still running:
  - `fullyIdle: true` is serialized as `"fullyIdle": true` → `args["fullyIdle"] = "1"`.
  - `fullyIdle: false` is omitted from JSON (or `"fullyIdle": false` if populated).
- `impulse-protocol/src/args.rs:761-763` only inserts `"fullyIdle"` when `object.get("fullyIdle").and_then(Value::as_bool)` is `Some(_)`.
- `impulse-app/src/agent_hooks.rs:1232-1240` (`agy_waits_for_subagents`) checks `args.get("fullyIdle").map(String::as_str) == Some("0")`, which evaluates to `false` when `"fullyIdle"` is absent.
- Consequences when `agy` stops with background subagents running:
  1. `apply_hook` (`agent_hooks.rs:1359-1361`) sets `background = Some(Vec::new())`, calling `subagents.still_running(&[], now)` and prematurely clearing all running and pending subagents.
  2. The turn ends (`AgentState::Done`) instead of entering `AgentHook::AwaitingSubagents`.
  3. Any not-yet-started background subagent then fails `launching` in `agy_subagent` (`agent_hooks.rs:1217-1221`), so its hooks are misattributed to the parent agent and overwrite `tracker.session`.

#### Proposed changes
- **`impulse-app/src/agent_hooks.rs`**
  - In `agy_waits_for_subagents` (lines 1232-1240), treat any `agy` `Stop` without an explicit `"fullyIdle": "1"` as not fully idle:
    ```rust
    fn agy_waits_for_subagents(
        agent: Option<&str>,
        event: &str,
        args: &BTreeMap<String, String>,
    ) -> bool {
        agent == Some("agy")
            && event == "Stop"
            && args.get("fullyIdle").map(String::as_str) != Some("1")
    }
    ```
  - Why this is safe when `fullyIdle` is omitted on a normal `Stop` (e.g. older `agy` without the field, or non-subagent background work): `apply_hook` (`agent_hooks.rs:1384-1393`) already gates `still_running` on `subagents.running_count() > 0 || subagents.is_launching()`, and only maps `AgentHook::Stopped` to `AgentHook::AwaitingSubagents` when `still_running || subagents.awaiting_reports(now) > 0`. With no subagents active, `Stop` still transitions cleanly to `Done`.
  - Keep `impulse-protocol/src/args.rs:761-763` unchanged (preserving wire fidelity and compatibility with older `impulse` CLI binaries).

#### Tests to add / update
- **`impulse-app/src/agent_hooks.rs`**
  - Update `antigravitys_subagents_outlive_a_stop_that_isnt_fully_idle` (line 1834): assert `agy_waits_for_subagents(Some("agy"), "Stop", &args(&[]))` is `true` (omitted proto3 `false`), `Some("0")` is `true`, `Some("1")` is `false`, and non-`agy` / non-`Stop` is `false`.
  - Run the full background-subagent lifecycle in that test (or a sibling test) with `&[]` (omitted `fullyIdle`) on `Stop`, verifying running and pending subagents survive until their `SubagentStop` and the follow-up turn's `Stop` with `fullyIdle: "1"`.
  - Add a test confirming `Stop` with omitted `fullyIdle` and **no** running/launching subagents leaves `running_count() == 0`, `!is_launching()`, and `awaiting_reports == 0`.
- **`impulse-protocol/tests/control_protocol.rs`**
  - Add cases in `antigravity_hooks_read_their_camel_case_input` (or a dedicated test) for `Stop` with `"fullyIdle": false` (`Some("0")`), `"fullyIdle"` omitted (`None`), and `"fullyIdle": true` (`Some("1")`), plus `PreInvocation` with `"invocationNum"` omitted (`None`).

---

### 3. Other `agy` integration edge cases

#### 3a. Isolated `agy` subagents (`Workspace: "branch"` / `"share"`) falsely treated as sharing the checkout
- **Where:** `impulse-kit/src/agents/subagents.rs:82-84, 101-106, 331, 365-404`.
- **Bug:** `args.rs:733-735` sets `toolIsolated = "1"` for `Workspace: "branch" | "share"`, and `Subagents::launching` stores `Call.shares_checkout = !isolated && !is_read_only(&agent_type)`. However, `Subagents::started` (`subagents.rs:365-404`) pops the `Call`, drops `call.shares_checkout`, and computes `Subagent.worktree = cwd.and_then(worktree_of)`. Because `worktree_of` (`subagents.rs:101-106`) only recognizes `/.claude/worktrees/`, `worktree` is always `None` for Antigravity, so `Subagent::edits_shared_checkout()` returns `true` and `start_note` / `agy_launch_note` emit false shared-checkout warnings.
- **Proposed change:** Store `isolated: bool` (or `shares_checkout: bool`) from `Call` onto `Subagent` in `Subagents::started`, and have `Subagent::edits_shared_checkout()` return `!self.isolated && self.worktree.is_none() && !is_read_only(&self.agent_type)` (and/or treat a `cwd` outside the parent's `pane` as isolated).
- **Test to add (`impulse-kit/src/agents/subagents.rs`):** Call `launching(..., /* isolated */ true)` followed by `started(...)` with a non-`.claude/worktrees/` path; assert `!subagent.edits_shared_checkout()`, `start_note` is `None`, and `agy_launch_note` does not warn about shared checkout edits.

#### 3b. Proto3-omitted `invocationNum` test coverage
- **Where:** `impulse-kit/src/agents/hook_events.rs:132`, `impulse-protocol/src/args.rs:703-705`.
- **Status:** Already works at runtime (`invocation.unwrap_or(0) == 0`), but lacks an explicit unit test.
- **Test to add (`impulse-kit/src/agents/hook_events.rs`):** Assert `agy_starts_turn("PreInvocation", None)` is `true` and `hook_with(Some("agy"), "PreInvocation", None, None, Details::default()) == Some(AgentHook::PromptSubmitted)`.

#### 3c. Minor follow-ups (lower priority)
- **Stale `pending_hook_notes` for finished `agy` subagents (`impulse-app/src/agent_hooks.rs:1325-1356`):** On a subagent's `Stop`, remove its `conversationId` entry from `t.agent.pending_hook_notes` instead of holding it until the parent's next `SessionStart` or `end_agent`.
- **`agy_subagent` misclassification & denied `invoke_subagent` (`impulse-app/src/agent_hooks.rs:1217-1219`):** If a `PreToolUse` for `invoke_subagent` is denied or fails without starting a subagent, `self.pending` keeps the `Call` until the next turn or a fully-idle `Stop`, leaving `is_launching()` true. Clearing a matching pending call on `PostToolUse` error (or tightening `launching`) avoids misclassifying a new conversation as a subagent.
- **Merge guard `force_ask` and approval prompts do not enter `NeedsInput` (`impulse-kit/src/agents/hook_installer.rs:672-678`, `impulse-app/src/agent_hooks.rs:969`):** `AGY_HOOKS` has no `Notification` event, so Impulse stays in `Working` both when `agy` pauses for a general tool/MCP approval prompt (hiding its input bar) and when Impulse returns `hook_reply::agy_ask` (`{"decision":"force_ask",...}`). General approval prompts depend on upstream `agy` adding a `Notification` hook; Impulse-initiated `agy_ask` can transition to `NeedsInput` locally (clearing back to `Working` on `PostToolUse` / `PreInvocation`).
- **`run_command` `Cwd` parameter ignored (`impulse-protocol/src/args.rs:710-712`):** `agy_arguments` only reads top-level `cwd` (`hookCwd`), not `toolCall.args.Cwd`, so a `run_command` targeting another repo via `Cwd` evaluates merge/dependency checks against the workspace root.

#### 3d. Additional fixes from live-test findings
- **Keep parent `AgentStateMachine` alive during long-running subagents (`impulse-kit/src/agents/state_machine.rs:438-440, 469-474`, `impulse-app/src/agent_hooks.rs:1325-1356`):**
  - Add a `touch_hook(&mut self, now: Instant)` helper on `AgentStateMachine` (updating `self.last_hook = Some(now)` without changing `state` or clearing `awaiting_subagents`).
  - Call `t.agent.machine.touch_hook(Instant::now())` and `t.schedule_agent_tick(cx)` inside `apply_hook`'s early-return branch for `agy` subagent hooks (and similarly when non-`agy` subagent lifecycle hooks arrive while `Working`), so active subagents running longer than `silence_with_hooks` (300 s) don't expire the parent turn.
  - **Tests to add (`impulse-kit/src/agents/state_machine.rs`):** Enter `AwaitingSubagents`, advance 200 s, call `touch_hook`, advance another 200 s (400 s total > `silence_with_hooks`), and assert `tick` returns `false` and state remains `Working` (`awaiting_subagents() == true`), then expires 300 s after the last `touch_hook`.
- **Pass `--add-dir <common-git-dir>` when launching `agy` in a task worktree (`impulse-kit/src/agents/task_requests.rs:244-256`, `impulse-app/src/task_sheet.rs:1311-1321`):**
  - Extend `task_requests::command` (or pass an optional extra directory for `agy`, using `common` already computed in `task_sheet.rs`) to append `--add-dir <quoted common-git-dir>` when starting `agy` in a worktree task, so `git` commands inside `agy`'s sandbox can read/write `<main-repo>/.git/worktrees/<task>` without bypassing the sandbox. (Verify `agy --add-dir` CLI support and add a `task_requests::command` unit test covering bash/zsh/fish quoting.)
- **Document MCP-over-CLI guidance for `agy` sandbox (`docs/agents.md`):**
  - Note under Antigravity in `docs/agents.md` that `agy`'s sandbox blocks access to `$IMPULSE_SOCKET` (causing `impulse` CLI commands such as `impulse tasks send` to fail with `couldn't reach Impulse`), so `agy` should prefer Impulse's MCP tools (`send_to_task`, `list_tasks`, `list_workspaces`, `list_turns`, etc.), which work inside the sandbox.
- **Avoid `agy`'s 3m0s MCP client timeout on `wait_for_task` (`impulse-protocol/src/mcp/tools.rs:96, 154`, `docs/agents.md`):**
  - Document (and/or recommend in `wait_for_task`'s tool description) keeping `timeout_seconds` comfortably below 180 s (e.g. `<= 120`–`150` s) when called from `agy`, so `wait_for_task` returns cleanly before `agy`'s 3-minute MCP client deadline expires.
