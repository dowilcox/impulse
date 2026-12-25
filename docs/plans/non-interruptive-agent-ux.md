# Non-Interruptive Multi-Project Agent UX, Toast Placement & Inter-Agent Messaging

Research and implementation plan addressing three compounding friction points
when running one or more coordinating agents across multiple projects and tasks
in Impulse:

1. **Interruptive task popups and focus stealing** (`create_task`, `finish_task`,
   `archive_task`, `send_to_task`, `open_workspace` / `close_workspace`) ripping
   keyboard focus away mid-keystroke and switching active workspaces.
2. **Bottom-center toast notifications** (`toasts.rs`) directly covering the
   Warp-style terminal input bar, shell prompts, and agent TUI prompts.
3. **No option to allow all inter-agent messages across tasks/projects**
   (`agent_task_messages`), causing repeated permission popups when coordinating
   work across repositories or sending more than 5 messages in a turn.

> **Superseded in part:** the Agents inbox popover and the Agent Activity tab this plan describes are now one thing, the Agents menu and the window-wide view (see `docs/agents.md`).

---

## Root-Cause Audit (What Happens Today)

Reading the current implementation revealed that focus interruptions come from
**two separate layers** — fixing only modal dialogs would still leave users
getting yanked between workspaces.

### Layer A — Focus-stealing modal dialogs
- **`create_task` (`impulse-app/src/agent_tasks.rs:940` → `task_sheet.rs:1443`)**:
  Opens `TaskSheet` via `overlays::open_dialog` and immediately calls
  `title.focus(window, cx)`. Keystrokes land inside the New Task title input,
  and `dialog.on_ok` binds `Return` to Create — risking accidental approval
  mid-command. Additionally, `ASKING` (`agent_tasks.rs:78`) only allows one
  prompt per window, so concurrent `create_task` calls from parallel tasks fail
  outright (`"Another task request is waiting for the user"`).
- **`archive_task` (`agent_tasks.rs:1487` → `task_cleanup.rs:384`)**:
  Calls `confirm(...)` → `Alert::show`, popping a modal over the window and
  binding `Return` to Archive.
- **`send_to_task` (`agent_messages.rs:1905`)**:
  Pops `Alert::new(title)` stealing focus and binding `Return` to Send.
- **`open_workspace` / `close_workspace` (`control_window.rs:309`)**:
  When `agent_workspaces = "ask"`, pops a modal `Alert`.

### Layer B — Focus-stealing background workspace & tab switches
- **`create_task` even with `agent_task_creation = "trusted_projects"` (`task_sheet.rs:1686` → `tasks.rs:1587`)**:
  `open_task_workspace` unconditionally calls `add_tab` + `activate_workspace` +
  `focus_active`. Even when auto-creating a task *without asking*, Impulse yanks
  the user out of their current project and focuses the new task's terminal.
- **`finish_task` (`agent_tasks.rs:1322` → `task_finish.rs:781, 1267, 1322`)**:
  A single agent-initiated `finish_task` can steal focus up to **three times**:
  1. `agent_task_workspace` → `open_task_workspace` switches to the task if closed.
  2. `open_finish_task` calls `activate_workspace` + `add_tab` to show the Finish tab.
  3. `finish_check` calls `activate_workspace` + `add_tab` to show the check
     terminal; then `end_check` calls `reveal_finish` to switch back to the
     Finish tab.
  *(By contrast, `control_window.rs` already supports non-focusing background
  workspaces via `add_workspace` and background tabs via `insert_tab`.)*

### Layer C — Bottom-center toast collisions
- `impulse-app/src/toasts.rs:155-177` positions the toast stack with
  `left_0().right_0().bottom(px(metrics::STATUS_BAR_HEIGHT + 18. + 10.))` and
  `items_center()`.
- Every primary typing target in Impulse — the Warp-style terminal input bar
  (`terminal_input_bar.rs`), shell prompts, and agent TUI composers (Claude
  Code, Pi, Codex, opencode, Antigravity) — sits at the **bottom** of the pane.
  Bottom-center toasts land directly over active typing.

### Layer D — Cross-project & per-turn message prompts
- `agent_task_messages` (`impulse-kit/src/settings.rs:178`) only supports
  `ask` | `trusted_projects` | `off`.
- In `impulse-kit/src/agents/task_requests.rs:193-214`, `trusted_projects` still
  forces a popup whenever:
  1. `from_other_repository == true` (very common when a single coordinator works
     across multiple repositories or from Scratch),
  2. either repo or `.impulse/project.toml` is untrusted, or
  3. `sent_this_turn >= MESSAGES_PER_TURN` (5 messages in a turn).

---

## UX Research: Alternatives Considered for Agent Approvals

| Pattern | Pros | Cons | Verdict |
|---|---|---|---|
| **1. Unified Pending Requests Queue in Agents Inbox + Top-Right Actionable Toasts + Sidebar Chips** | Zero focus theft; supports N concurrent requests across multiple projects; reuses existing titlebar Agents Inbox + `AgentActivityView` + sidebar chips; 1-click approve or full-sheet Review on user's schedule. | Slight learning curve for users who expect immediate popups (mitigated by clear top-right toast + titlebar badge + optional `"modal"` legacy setting). | **Recommended** |
| **2. Full-width Workbench Top/Bottom Banner** | Always visible without opening a popover. | Changes content height whenever a request arrives/leaves, triggering terminal `SIGWINCH` resizes and layout jump; only fits 1 request cleanly. | Reject |
| **3. Idle-timer Deferred Modal** | Still shows full sheet automatically. | Pops a modal the moment you pause 2 seconds to think, often right as you resume typing. | Reject |

---

## Implementation Plan

### Phase 1: Non-Blocking Toast Notifications (Top-Right Default + Configurable Position)

**Goal:** Toasts never cover terminal input bars, shell prompts, or agent composers.

1. **Add `toast_position` setting** (`impulse-kit/src/settings.rs`):
   - Key: `toast_position: String = "toast_position" => "top_right".into()`.
   - Choices in Settings ▸ General ▸ Window (right beside `pane_headers`):
     - `"top_right"` — **Top right** *(default)*
     - `"top_center"` — **Top center**
     - `"bottom_right"` — **Bottom right**
     - `"bottom_center"` — **Bottom center**
   - Validate in `Settings::normalize()`, auto-exported to JSON schema, add unit
     tests in `settings.rs` and `settings_schema.rs`.
2. **Reposition `toasts::layer`** (`impulse-app/src/toasts.rs`, `workbench.rs`):
   - Read `SettingsStore::get(cx).toast_position`.
   - For `"top_right"` (default): anchor at
     `top(px(metrics::TITLEBAR_HEIGHT + 10.))` (plus banner height when
     `settings_banner` is visible) and `right(px(14.))` with `items_end()` —
     no full-width `left_0().right_0()` container.
   - Top placements stack newest-first (top-down); bottom placements keep
     bottom-up stacking above `STATUS_BAR_HEIGHT + 14.`.
   - Top-right aligns directly below the titlebar's Agents Inbox button and
     Review diff pill, connecting agent toasts spatially to where pending
     requests live.
3. **Hover-to-pause dismiss timer** (`impulse-app/src/toasts.rs`):
   - Track hovered toast IDs so an actionable toast (e.g. `Review`, `Undo`,
     `Open Finish`) does not vanish mid-click while the cursor is over it; resume
     shortly after hover leaves.
4. **Verify debug snapshots & docs shots:**
   - Keep `crate::overlays::probe()` on every toast so `debug_snapshot` and
     `scripts/docs/shots.py` continue cropping toasts accurately.

**Files:** `impulse-kit/src/settings.rs`, `impulse-kit/src/settings_schema.rs`,
`impulse-app/src/toasts.rs`, `impulse-app/src/workbench.rs`.

---

### Phase 2: "Allow All Agent Messages" Setting (Off by Default)

**Goal:** Eliminate inter-agent message popups across all tasks and repositories
for users who opt in, while keeping the safe `"ask"` default.

1. **Split `MessageSetting` from `Setting`** (`impulse-kit/src/agents/task_requests.rs`):
   - Keep `Setting { Ask, TrustedProjects, Off }` for `agent_task_creation`.
   - Introduce `MessageSetting { Ask, TrustedProjects, Always, Off }` for
     `agent_task_messages`.
   - In `decide_message(setting: MessageSetting, request: MessageRequest)`:
     - `MessageSetting::Off` → `MessageDecision::Refuse(...)`
     - `MessageSetting::Always` → `MessageDecision::Send` unconditionally
       (bypasses `from_other_repository`, trust checks, and the 5-message prompt
       cap so no popup is ever triggered).
     - `MessageSetting::TrustedProjects` / `MessageSetting::Ask` → unchanged.
   - Existing non-modal safety rails remain active in `Always` mode:
     - `WaitGraph` circular deadlock prevention,
     - `STOP_BLOCKS = 6` consecutive Stop-hook cap,
     - `BRIEF_LIMIT` (16 KiB) & control-char sanitization,
     - explicit `"Message from <sender> ... (not from the user)"` framing,
     - `DraftGuard` (never types over the user's unsent terminal draft).
     - **High silent circuit-breaker (`ALWAYS_MESSAGES_PER_TURN = 50`):**
       in `Always` mode, messages never trigger a user popup, and instead refuse
       with a clear error back to the sending agent if a single sender hits 50
       messages to the same target in one turn — protecting against accidental
       infinite loops without ever interrupting the user.
2. **Expose in Settings** (`impulse-kit/src/settings.rs`):
   - Default remains `"ask"` (so allowing all messages is **off by default**).
   - `agent_task_messages` choices:
     - `"ask"` — **Ask me** *(default)*
     - `"trusted_projects"` — **Send in trusted projects**
     - `"always"` — **Allow all (any task or project)**
     - `"off"` — **Don't allow it**
   - Update `Settings::normalize()` and existing invalid-value test at
     `settings.rs:1331` (which currently uses `"always"` as a dummy invalid
     value).
3. **Update `agent_messages.rs`**:
   - Switch `send_resolved` and `drop_revoked` to `MessageSetting::from_setting`.
   - Ensure `drop_revoked` only drops queued messages under `Always` if the user
     later switches `agent_task_messages` to `"off"`.
   - Add unit tests in `impulse-kit/src/agents/task_requests.rs` and
     `impulse-app/src/agent_messages.rs`.

**Files:** `impulse-kit/src/agents/task_requests.rs`, `impulse-kit/src/settings.rs`,
`impulse-app/src/agent_messages.rs`.

---

### Phase 3: Silent Background Execution for Agent-Driven Tasks & Finishes

**Goal:** Agent-initiated `create_task` and `finish_task` never steal active
workspace, active tab, or keyboard focus from the user.

1. **Background `open_task_workspace`** (`impulse-app/src/tasks.rs`):
   - Add `focus: bool` parameter (or `open_task_workspace_with_focus`).
   - When `focus == false`:
     - If already open, return its index without calling `activate_workspace`.
     - If new, insert before `Scratch`, preserve `self.active` by incrementing
       `self.active += 1` when `at <= self.active` (matching `add_workspace` in
       `workbench.rs:1860`), spawn the terminal, attach it via `insert_tab` (not
       `add_tab`), and call `refresh_task_states(cx)` + `cx.notify()`.
   - Call sites:
     - `create_task_without_asking` (`without_asking == true`): `focus = false`.
       Its top-right toast adds an **`Open`** button alongside **`Undo`**.
     - `agent_task_workspace` (used by `finish_task_from_agent` and
       `archive_task_from_agent`): `focus = false`.
     - User-approved agent `create_task`: `focus = false` by default (so
       approving several queued tasks in a row keeps you where you are; toast
       offers **`Open`**).
     - Manual user `New Task`: stays `focus = true`.
2. **Background `finish_task` pipeline** (`impulse-app/src/task_finish.rs`, `agent_tasks.rs`):
   - Add `background_run: bool` on `TaskFinishView`.
   - Add `open_finish_task_in_background(index, window, cx)`:
     - Finds existing `TaskFinish` tab or creates one and attaches it via
       `insert_tab(index, Surface::TaskFinish(view))` — **no `activate_workspace`,
       no `reveal_tool`, no `focus_active`**.
     - Sets `view.background_run = true`.
   - When the user manually clicks `Finish` / `Continue` / `Clean Up` inside the
     Finish tab, clear `background_run = false`.
   - In `finish_check`: when `view.background_run` is true (or the Finish tab is
     not currently focused), attach the check terminal via `insert_tab` without
     `activate_workspace` or `focus_active`.
   - In `end_check`: when `view.background_run` is true, do **not** call
     `reveal_finish`.
   - If `trust_project_config` needs user trust while `background_run` is true:
     pause the Finish step with `Status::Waiting` instead of popping a modal
     trust dialog mid-keystroke.
   - When an agent-started Finish stops at `Status::Waiting` (ready to land /
     clean up), needs first-time landing selection (`!has_landing()`), or fails
     (`Status::Failed`):
     - Do **not** switch workspaces.
     - Surface it in the Agents Inbox (Phase 4), show a sidebar chip on the task
       row (`Ready to finish` / `Finish needs input`), and show a non-blocking
       top-right toast with **`Review & Land`** (and **`Land Now`** when landing
       is already configured and ready).

**Files:** `impulse-app/src/tasks.rs`, `impulse-app/src/task_sheet.rs`,
`impulse-app/src/task_finish.rs`, `impulse-app/src/agent_tasks.rs`.

---

### Phase 4: Unified Non-Modal Agent Request Queue & Inbox Triage UI

**Goal:** Replace interruptive approval popups (`create_task`, `archive_task`,
`send_to_task`, `open_workspace` / `close_workspace`) with a concurrent,
non-focus-stealing approval queue integrated into the Agents Inbox, Agent
Activity tab, sidebar, and top-right toasts.

1. **New `agent_requests.rs` module** (`impulse-app/src/agent_requests.rs`):
   - Window-scoped queue `AgentRequestQueue` holding `PendingRequest` entries
     (each with `id`, `created_at`, `kind`, `title`, `requester`, `repository`,
     cancellation check, `review` callback, optional 1-click `approve` callback,
     and `decline` callback):
     - `NewTask` (`create_task` when `Decision::Ask`) — removes the single-slot
       `ASKING` bottleneck so an agent can submit multiple parallel task requests
       simultaneously without requests #2+ failing!
     - `ArchiveTask` (`archive_task`)
     - `SendMessage` (`send_to_task` when `MessageDecision::Ask`)
     - `OpenWorkspace` / `CloseWorkspace` (`agent_workspaces = "ask"`)
   - **Live Finish-Ready items**: derived dynamically from open `TaskFinishView`
     entities where `stops_before_landing` paused at `Status::Waiting` (or
     first-time landing choice is needed) so they automatically disappear if the
     user lands or closes the Finish tab manually.
   - **Automatic pruning**: if a waiting caller disconnects (`reply.is_closed()`)
     or the window closes, remove the entry automatically and send a clean
     failure if needed.
   - Bump `agent_messages::bump_activity()` and `badge::update(cx)` whenever the
     queue changes.
2. **Setting for presentation style** (`impulse-kit/src/settings.rs`):
   - `agent_request_prompts`: `"inbox"` (**Queue in Agents inbox**, default) |
     `"modal"` (**Show dialog immediately**, legacy behavior for users who
     prefer immediate popups).
   - When set to `"inbox"` (default):
     - Enqueue the request — **zero focus theft**.
     - Post a compact top-right toast announcing the request with `[Review]`
       (opens the existing prefilled `TaskSheet` / `Alert` / Finish tab on
       demand) and `[Decline]` (or `[Approve]` where 1-click safe).
     - Refresh the titlebar Agents Inbox pill and Dock badge.
3. **Upgrade the Titlebar Agents Inbox** (`impulse-app/src/agent_views.rs`):
   - Show the titlebar Agents Inbox button whenever `agents` is non-empty **OR**
     there are pending requests / Finish-ready tasks.
   - Display pending request count distinctly in the pill (e.g.
     `bell-dot · 2 requests · 3 working` or combined waiting badge with clear
     tooltip breakdown).
   - Add a pinned **"Needs Approval"** section at the top of the Agents popover
     (above running agents):
     - Each row shows request icon, title (e.g. `New task · fix-auth`),
       origin (`Claude Code · project-a`), relative age, and inline action
       buttons:
       - `NewTask`: **Review…** (opens prefilled `TaskSheet`), **Approve**
         (1-click create in background when ready), **Decline**.
       - `FinishReady`: **Open Finish**, **Land / Clean Up** (1-click resume in
         background when landing method is already saved).
       - `ArchiveTask`: **Review…** (shows uncommitted/ignored file warnings),
         **Decline**.
       - `SendMessage`: **Review…** (full message + "Allow until quit"),
         **Send**, **Decline**.
       - `Workspace`: **Open / Close**, **Decline**.
     - Full keyboard triage inside the popover: `↑`/`↓` across both pending
       requests and agents, `↩` to Review/Open, `A` to Approve/Land (when
       1-click eligible), `D` to Decline.
   - When a user opens a queued `TaskSheet` / `Alert` via `Review…` and closes
     it, focus cleanly returns to whatever pane the user was in before.
4. **Mirror in `AgentActivityView` & Sidebar & Dock Badge**:
   - **`agent_activity.rs`**: add a top **"Pending Approvals & Ready to Finish"**
     card with the same inline Review / Approve / Decline actions.
   - **`task_sidebar.rs`**: render a compact `"Ready to finish"` chip on task
     rows whose Finish tab is waiting for landing, and include pending Finish /
     Archive requests in collapsed repository attention counts.
   - **`badge.rs`**: include pending approval count + Finish-ready count in the
     macOS Dock / Linux launcher badge count.
   - **Command palette / shortcut** (`commands.rs`, `keybindings.rs`): add
     `review_next_agent_request` (**Review Next Agent Request**) so keyboard
     users can finish typing, hit one shortcut to review the next queued request,
     and immediately return to work.

**Files:** `impulse-app/src/agent_requests.rs` (new), `impulse-app/src/agent_views.rs`,
`impulse-app/src/agent_activity.rs`, `impulse-app/src/agent_tasks.rs`,
`impulse-app/src/agent_messages.rs`, `impulse-app/src/control_window.rs`,
`impulse-app/src/task_sidebar.rs`, `impulse-app/src/badge.rs`,
`impulse-app/src/commands.rs`, `impulse-kit/src/keybindings.rs`,
`impulse-kit/src/settings.rs`.

---

### Phase 5: Documentation & Verification

1. **Documentation updates (in the same work):**
   - `AGENTS.md`: add `agent_requests.rs`, `MessageSetting`, `toast_position`,
     `agent_request_prompts`, and background Finish/Create notes.
   - `docs/agents.md`: document `agent_task_messages = "always"`,
     `agent_request_prompts`, and the non-modal approval queue in the Agents
     Inbox.
   - `docs/tasks.md`: document background agent task creation and background
     agent Finish flows.
   - `docs/settings-and-themes.md` & `docs/terminal.md`: add `toast_position`,
     `agent_request_prompts`, and the `"always"` option on `agent_task_messages`.
2. **Automated tests & smoke checks:**
   - Rust unit tests:
     - `impulse-kit`: `MessageSetting::Always` policy tests (cross-repo,
       untrusted, past 5 messages/turn), `toast_position` & `agent_request_prompts`
       normalization + JSON schema validation.
     - `impulse-app`: `AgentRequestQueue` enqueue/approve/decline/disconnect
       pruning, `drop_revoked` under `Always`, `open_task_workspace(..., false)`
       preserving `self.active` when inserting before `Scratch`.
   - Live/smoke verification (`scripts/smoke/scenarios.py` + manual app run):
     - Confirm typing in Project B is completely uninterrupted while an agent in
       Project A calls `create_task` (both `ask` and `trusted_projects`),
       multiple parallel `create_task` calls, `finish_task` (with a check script),
       and `archive_task`.
     - Confirm toasts appear top-right above content and never cover the
       terminal input bar; verify all 4 `toast_position` values.
     - Confirm `agent_task_messages = "always"` delivers cross-repo messages and
       6+ messages in one turn with zero popups, while default `"ask"` still
       prompts (via the Inbox queue).

---

## Confirmed Decisions

1. **`agent_task_messages = "always"` per-turn cap:** Use a high silent
   circuit-breaker (`ALWAYS_MESSAGES_PER_TURN = 50`) that returns a clear error
   to the sending agent if tripped — never showing a popup to the user — in
   addition to `WaitGraph` deadlock detection and `STOP_BLOCKS = 6`.
2. **Toast default:** **Top-Right** (`"top_right"`) as the new default, with
   `toast_position` (`top_right`, `top_center`, `bottom_right`, `bottom_center`)
   in Settings ▸ General ▸ Window and hover-to-pause on auto-dismiss.
3. **Inbox actions for queued `New Task` and `Finish Ready`:** Provide **both**
   `Review…` (opens full prefilled `TaskSheet` / Finish tab) **and** 1-click
   `Approve` / `Land` (or `Clean Up`) directly inside the Agents Inbox popover
   and `AgentActivityView`.
