//! Coding agents in a terminal (the Swift `TerminalTab+Agent` and the
//! attention parts of `TerminalTab`): notices when the foreground program
//! is a known agent (Claude Code, Codex, ...) and follows what it's doing
//! with `AgentStateMachine`, fed from the terminal's own signals (output,
//! keys, titles, bells, progress and notifications) and from the hooks its
//! agent reports through `impulse hook`. A terminal that wants the user
//! (a bell, a program's notification, an agent that needs input or
//! finished) while nobody is looking at it marks its tab, and asks the
//! window for a desktop notification ([`AgentSignal::Notify`]).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Task, Window};
use impulse_kit::agents::event_log::{AgentEventKind, SavedLastTurn};
use impulse_kit::agents::known_agents::{self, AgentKind};
use impulse_kit::agents::state_machine::{AgentEvent, AgentHook, AgentState, AgentStateMachine};
use impulse_kit::agents::subagents::Subagents;
use impulse_kit::agents::task_messages::{DraftGuard, TurnEnd};
use impulse_terminal::osc_scanner::ProgressState;
use impulse_terminal::TerminalEvent;

use crate::settings::store::SettingsStore;
use crate::terminal::view::TerminalView;

/// What a terminal tells the window about its agent and attention.
pub enum AgentSignal {
    /// The agent came, went, or changed state; or the attention mark did.
    Changed,
    /// A desktop notification, shown while the window isn't active;
    /// `sound`: with the notification sound (when it's on), which a bell
    /// that already beeped goes without.
    Notify {
        title: String,
        body: String,
        sound: bool,
    },
    /// Text for an agent in another terminal (a command block sent with
    /// Send to Agent): the window picks the agent.
    SendToAgent(String),
    /// The toolbelt's Review Turn (`None`: the last turn) and Restore Files
    /// to Before a turn, by its index among the terminal's turns.
    ReviewTurn(Option<usize>),
    RestoreTurn(usize),
    /// The toolbelt's Compose: the window opens the composer.
    Compose,
    /// A composed message is in the prompt of this agent without Return, as
    /// the agent waits for an answer (`TerminalView::paste_into_program`).
    ReturnHeld(String),
    /// The toolbelt's Open Worktree for a subagent: the window shows the
    /// folder as a workspace.
    OpenFolder(String),
}

impl gpui_kit::EventEmitter<AgentSignal> for TerminalView {}

/// One bell, attention request and beep per this interval.
const BELL_INTERVAL: Duration = Duration::from_millis(250);
/// Until the terminal is looked at, at most one bell or program
/// notification per this interval.
const NOTIFICATION_INTERVAL: Duration = Duration::from_secs(5);
/// Debounce before sending a follower `NeedsInput` lifecycle note so rapid
/// interactive approvals don't spam the parent agent.
const NEEDS_INPUT_DEBOUNCE: Duration = Duration::from_secs(6);

/// What initiated the current (or most recent) agent turn in a terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnOrigin {
    /// Started on the task's initial brief (`create_task` / `TaskSheet` brief).
    InitialBrief,
    /// Started by delivering an inter-agent `Mailbox` message (`send_to_task`).
    AgentMessage(String),
    /// Started solely by delivering a one-way `Mailbox::add_note` system note.
    SystemNote,
    /// Started interactively by the user in the terminal.
    #[default]
    UserInteractive,
}

/// A terminal's agent and attention state.
pub(crate) struct AgentTracker {
    /// The terminal's stable id (the Swift `TerminalTab.id`): checkpoint
    /// refs and command-block ids name the terminal by it.
    pub id: String,
    pub agent: Option<AgentKind>,
    pub machine: AgentStateMachine,
    /// The agent was recognized from its hooks, not its process.
    from_hooks: bool,
    /// Its hooks report its state (an MCP `set_status` mustn't argue).
    pub reports_by_hook: bool,
    /// The agent's session, for resuming it: (agent id, session id).
    pub session: Option<(String, String)>,
    /// What `impulse status` last said.
    pub status_message: Option<String>,
    /// The tab's attention dot.
    pub needs_attention: bool,
    /// Files a shared-file note was already given for.
    pub shared_file_notes: HashSet<String>,
    /// The subagents it runs, from its hooks (Claude Code).
    pub subagents: Subagents,
    /// The user is looking at the terminal (its window is active and it
    /// has the keyboard), as of the last frame.
    watched: bool,
    /// The bell or program notification being handled went to the desktop.
    event_was_notified: bool,
    last_bell: Option<Instant>,
    /// When the system was last asked to draw attention to the window.
    last_bounce: Option<Instant>,
    /// When the last bell or program notification went to the desktop;
    /// `None` once the terminal has been looked at.
    last_coalesced: Option<Instant>,
    /// The latest one since, held until the interval is up.
    held: Option<Task<()>>,
    probe: Option<Task<()>>,
    tick: Option<(Instant, Task<()>)>,
    /// Ends a turn that waits for subagents' reports that don't come
    /// (`TerminalView::schedule_report_wait`).
    report_wait: Option<Task<()>>,
    progress_shown: bool,
    command_started: Option<Instant>,
    /// Text waiting for the agent to finish its turn (`agent_send`).
    pub pending_text: Vec<String>,
    /// Whether the user has typed into the agent's prompt without sending
    /// it: another agent's message isn't typed over it (`agent_messages`).
    pub draft: DraftGuard,
    /// The composer over the program (`agent_composer`), while it's open.
    pub composer: Option<gpui_kit::Entity<crate::agents::composer::AgentComposer>>,
    /// Give the composer the keyboard at the next frame.
    pub composer_focus_pending: bool,
    /// Redraws the toolbelt's elapsed time while it shows.
    pub toolbelt_tick: Option<Task<()>>,
    /// Notes for Antigravity that its tool events left (a PostToolUse can't
    /// add one), given at its next call to the model (PreInvocation): by
    /// conversation, `None` the pane's agent's own, else a subagent's.
    pub pending_hook_notes: Vec<(Option<String>, String)>,
    /// Antigravity's subagents: conversations of their own that report
    /// through the same hooks, which change the subagents, not the agent.
    pub agy_subagents: HashSet<String>,
    /// Last assistant message captured at turn end (`Stop` / transcript).
    pub(crate) last_turn_message: Option<String>,
    /// Message captured when a `Stop` hook became `AwaitingSubagents`, used if
    /// the turn ends via synthetic stop once subagent reports time out.
    pub(crate) awaiting_subagents_message: Option<String>,
    /// How the most recent completed turn ended.
    pub(crate) last_turn_end: Option<TurnEnd>,
    /// True when the agent exited mid-turn before completing a turn end.
    pub(crate) last_turn_exited: bool,
    /// Last tool reported by the agent's hooks.
    pub(crate) last_tool: Option<String>,
    /// What started the current (or last) turn.
    pub(crate) turn_origin: TurnOrigin,
    /// Queued origin for the next turn (set by brief typing, Mailbox paste, or user Return).
    pub(crate) next_turn_origin: Option<TurnOrigin>,
    /// Canonical workspace folders this agent sent `send_to_task` messages to during the current turn.
    pub(crate) messaged_folders_this_turn: HashSet<String>,
    /// Whether this agent called `finish_task` during the current turn.
    pub(crate) called_finish_this_turn: bool,
    /// Number of turns completed in this agent session.
    pub(crate) completed_turns: usize,
    /// Tool input / prompt summary captured when entering `NeedsInput`.
    pub(crate) last_permission_detail: Option<String>,
    /// Last shell command / child exit code observed in this terminal.
    pub(crate) last_exit_code: Option<i32>,
    /// Panes that already received an early `NeedsInput` wakeup (`wait_for_task`)
    /// during the current `NeedsInput` pause, so the 6 s debounce timer skips them.
    pub(crate) needs_input_notified_panes: HashSet<String>,
    /// 6-second debounce timer before notifying followers about `NeedsInput`.
    needs_input_timer: Option<Task<()>>,
}

impl Default for AgentTracker {
    fn default() -> Self {
        Self {
            id: new_terminal_id(),
            agent: None,
            machine: AgentStateMachine::new(Instant::now()),
            from_hooks: false,
            reports_by_hook: false,
            session: None,
            status_message: None,
            needs_attention: false,
            shared_file_notes: HashSet::new(),
            subagents: Subagents::default(),
            watched: false,
            event_was_notified: false,
            last_bell: None,
            last_bounce: None,
            last_coalesced: None,
            held: None,
            probe: None,
            tick: None,
            report_wait: None,
            progress_shown: false,
            command_started: None,
            pending_text: Vec::new(),
            draft: DraftGuard::default(),
            composer: None,
            composer_focus_pending: false,
            toolbelt_tick: None,
            pending_hook_notes: Vec::new(),
            agy_subagents: HashSet::new(),
            last_turn_message: None,
            awaiting_subagents_message: None,
            last_turn_end: None,
            last_turn_exited: false,
            last_tool: None,
            turn_origin: TurnOrigin::UserInteractive,
            next_turn_origin: None,
            messaged_folders_this_turn: HashSet::new(),
            called_finish_this_turn: false,
            completed_turns: 0,
            last_permission_detail: None,
            last_exit_code: None,
            needs_input_notified_panes: HashSet::new(),
            needs_input_timer: None,
        }
    }
}

impl Drop for AgentTracker {
    fn drop(&mut self) {
        if !self.subagents.is_empty() {
            crate::agents::messages::bump_subagent_activity();
        }
    }
}

impl AgentTracker {
    /// The agent's state, while there's an agent.
    /// At its prompt by its own report (`AgentStateMachine::ready_reported`):
    /// text typed in may be sent with Return.
    pub fn ready_reported(&self) -> bool {
        self.agent.is_some() && self.machine.ready_reported()
    }

    pub fn state(&self) -> Option<AgentState> {
        self.agent.as_ref().map(|_| self.machine.state())
    }

    /// The id the block tools name the terminal by.
    pub fn short_id(&self) -> String {
        self.id.to_lowercase().chars().take(8).collect()
    }

    /// The tool awaiting permission while in [`AgentState::NeedsInput`].
    pub(crate) fn requested_tool(&self) -> Option<&str> {
        self.agent
            .as_ref()
            .and_then(|_| self.machine.requested_tool())
    }

    /// Clear per-session turn telemetry when an agent exits or a fresh agent
    /// attaches to the terminal.
    pub(crate) fn reset_session_telemetry(&mut self, preserve_pending_origin: bool) {
        self.last_turn_message = None;
        self.awaiting_subagents_message = None;
        self.last_turn_end = None;
        self.last_turn_exited = false;
        self.last_tool = None;
        self.last_permission_detail = None;
        self.shared_file_notes.clear();
        if !preserve_pending_origin || self.next_turn_origin.is_none() {
            self.turn_origin = TurnOrigin::UserInteractive;
        }
    }

    /// Wire label for `turnEnded` ("finished", "failed", "interrupted", or "exited").
    pub(crate) fn turn_ended_label(&self) -> Option<&'static str> {
        if self.last_turn_exited {
            return Some("exited");
        }
        match &self.last_turn_end {
            Some(TurnEnd::Finished) => Some("finished"),
            Some(TurnEnd::Failed(_)) => Some("failed"),
            Some(TurnEnd::Interrupted) => Some("interrupted"),
            None => None,
        }
    }
}

/// A UUID-shaped id, as the Swift app names terminals.
fn new_terminal_id() -> String {
    let hex = crate::control::server::new_token().to_uppercase();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// How pressing a state is, for the inbox's order and a tab's glyph.
pub fn urgency(state: AgentState) -> u8 {
    match state {
        AgentState::NeedsInput => 4,
        AgentState::Done => 3,
        AgentState::Working => 2,
        AgentState::Idle => 1,
        AgentState::Exited => 0,
    }
}

/// "8s", "2m 05s", "1h 02m" (the Swift `durationText`).
pub fn duration_text(elapsed: Duration) -> String {
    let total = elapsed.as_secs_f64().round() as u64;
    if total < 60 {
        format!("{total}s")
    } else if total < 3600 {
        format!("{}m {:02}s", total / 60, total % 60)
    } else {
        format!("{}h {:02}m", total / 3600, (total % 3600) / 60)
    }
}

/// The desktop notification's headline when an agent wants the user.
pub fn headline(agent: &str, state: AgentState, cause: Option<&AgentEvent>) -> String {
    if state == AgentState::NeedsInput {
        return format!("{agent} needs your input");
    }
    match cause {
        Some(AgentEvent::Hook(AgentHook::Failed(error))) if error.is_empty() => {
            format!("{agent} stopped on an error")
        }
        Some(AgentEvent::Hook(AgentHook::Failed(error))) => format!("{agent} stopped: {error}"),
        _ => format!("{agent} finished"),
    }
}

impl TerminalView {
    /// The tab's title: the program's, or the shell's name.
    pub(crate) fn display_title(&self) -> String {
        if self.title.is_empty() {
            crate::workbench::workspace::shell_name()
        } else {
            self.title.clone()
        }
    }

    /// A backend event, before the view handles it.
    pub(crate) fn agent_observe(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        match event {
            // Programs resend the same title freely. (A working agent's
            // spinner changes it every frame, so the agent misses nothing.)
            TerminalEvent::TitleChanged(title) if *title != self.title => {
                self.agent_event(AgentEvent::Title(title.clone()), cx)
            }
            TerminalEvent::Bell => {
                // A program can ring thousands of times a second: one
                // beep and one attention request per interval.
                let now = Instant::now();
                let mut notified = false;
                if self
                    .agent
                    .last_bell
                    .is_none_or(|last| now.duration_since(last) >= BELL_INTERVAL)
                {
                    self.agent.last_bell = Some(now);
                    let beeped = SettingsStore::get(cx).terminal_bell;
                    if beeped {
                        crate::terminal::bell::ring();
                    }
                    if SettingsStore::get(cx).terminal_attention_on_bell {
                        self.request_attention(cx);
                        notified = self.post_notification(
                            self.display_title(),
                            "Bell".into(),
                            true,
                            !beeped,
                            cx,
                        );
                    }
                }
                self.agent_event_notified(AgentEvent::Bell, notified, cx);
            }
            TerminalEvent::Notification { title, body } => {
                let mut notified = false;
                if SettingsStore::get(cx).terminal_allow_notifications {
                    self.request_attention(cx);
                    if !title.is_empty() || !body.is_empty() {
                        let title = if title.is_empty() {
                            self.display_title()
                        } else {
                            title.clone()
                        };
                        notified = self.post_notification(title, body.clone(), true, true, cx);
                    }
                }
                let text = [title.as_str(), body.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                self.agent_event_notified(AgentEvent::Notification(text), notified, cx);
            }
            TerminalEvent::Progress { state, .. } => {
                let shown = *state != ProgressState::Hidden;
                if shown != self.agent.progress_shown {
                    self.agent.progress_shown = shown;
                    if self.agent.agent.is_some() {
                        self.agent_event(AgentEvent::Progress(shown), cx);
                    }
                }
            }
            TerminalEvent::AttentionRequest(value) => match value.as_str() {
                "once" | "yes" => self.request_attention(cx),
                "no" => self.set_needs_attention(false, cx),
                _ => {}
            },
            TerminalEvent::CommandStart => {
                self.agent.last_exit_code = None;
                self.agent.command_started = Some(Instant::now());
            }
            TerminalEvent::CommandEnd(code) => {
                self.agent.last_exit_code = Some(*code);
                self.long_command_finished(*code, cx);
            }
            TerminalEvent::CommandBlockStarted(_) => self.start_agent_probe(cx),
            TerminalEvent::CommandBlockEnded(_) => {
                self.agent.probe = None;
                crate::agents::messages::clear_task_starting(&self.cwd);
                self.end_agent(cx);
                self.agent.progress_shown = false;
            }
            TerminalEvent::ChildExited(code) => {
                self.agent.last_exit_code = Some(*code);
                crate::agents::messages::clear_task_starting(&self.cwd);
                self.end_agent(cx);
            }
            _ => {}
        }
    }

    /// The program wrote to the terminal.
    pub(crate) fn agent_output(&mut self, cx: &mut Context<Self>) {
        if self.agent.agent.is_some() {
            self.agent_event(AgentEvent::Output, cx);
        }
    }

    /// The user typed into the program (`submit`: pressed Return).
    pub(crate) fn agent_key(&mut self, submit: bool, cx: &mut Context<Self>) {
        if self.agent.agent.is_some() {
            let event = if submit {
                let had_draft = self.agent.draft.has_draft();
                self.agent.draft.submitted();
                if had_draft || self.agent.next_turn_origin.is_none() {
                    self.agent.next_turn_origin = Some(TurnOrigin::UserInteractive);
                }
                let pane = self.agent.id.clone();
                cx.defer(move |cx| crate::agents::messages::draft_sent(&pane, cx));
                AgentEvent::Submit
            } else {
                self.agent.draft.keystroke();
                AgentEvent::Keystroke
            };
            self.agent_event(event, cx);
        }
    }

    /// Whether the user is looking at the terminal, each frame. Looking
    /// clears its attention mark (and a finished turn is seen).
    pub(crate) fn agent_note_watched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let watched = window.is_window_active() && self.focus_handle().contains_focused(window, cx);
        if watched == self.agent.watched {
            return;
        }
        self.agent.watched = watched;
        if watched {
            cx.defer_in(window, |view, _, cx| view.clear_attention(cx));
        }
    }

    /// The user looked at the terminal.
    pub(crate) fn clear_attention(&mut self, cx: &mut Context<Self>) {
        self.set_needs_attention(false, cx);
        self.agent.last_coalesced = None;
        self.agent.held = None;
        self.agent_event(AgentEvent::Acknowledged, cx);
    }

    /// Flag the tab, unless the user is looking at the terminal; while the
    /// window isn't in front, also ask the system to draw attention to it
    /// (the Dock bounces, the taskbar entry is marked urgent), at most once
    /// per bell interval, as Swift's `requestAttention` does.
    pub(crate) fn request_attention(&mut self, cx: &mut Context<Self>) {
        // Watched only while its window is the active one: the flag is
        // what the last frame saw.
        if !self.agent.watched || cx.active_window() != Some(self.window_handle) {
            self.agent.watched = false;
            self.set_needs_attention(true, cx);
        }
        let now = Instant::now();
        if crate::agents::notify::app_in_front(cx)
            || self
                .agent
                .last_bounce
                .is_some_and(|last| now.duration_since(last) < BELL_INTERVAL)
        {
            return;
        }
        self.agent.last_bounce = Some(now);
        let window = self.window_handle;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.request_attention());
        });
    }

    fn set_needs_attention(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.agent.needs_attention != value {
            self.agent.needs_attention = value;
            if !value {
                crate::agents::notify::clear(cx.entity_id().as_u64(), cx);
            }
            cx.emit(AgentSignal::Changed);
            cx.notify();
        }
    }

    /// Ask the window for a desktop notification. It only shows one while
    /// it isn't active (in front, the tab's dot is enough). `coalesced`
    /// ones (bells and the program's own) go out at most once per interval
    /// until the terminal is seen; the latest held back meanwhile goes out
    /// when the interval is up. `sound`: with the notification sound
    /// (`AgentSignal::Notify`). Returns whether one went out now.
    pub(crate) fn post_notification(
        &mut self,
        title: String,
        body: String,
        coalesced: bool,
        sound: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if crate::agents::notify::app_in_front(cx) {
            return false;
        }
        if coalesced {
            let now = Instant::now();
            if let Some(last) = self.agent.last_coalesced {
                let since = now.duration_since(last);
                if since < NOTIFICATION_INTERVAL {
                    let wait = NOTIFICATION_INTERVAL - since;
                    self.agent.held = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |view, cx| {
                            view.agent.held = None;
                            view.post_notification(title, body, true, sound, cx);
                        });
                    }));
                    return false;
                }
            }
            self.agent.last_coalesced = Some(now);
        }
        cx.emit(AgentSignal::Notify { title, body, sound });
        true
    }

    /// A long command finished while nobody watched.
    fn long_command_finished(&mut self, code: i32, cx: &mut Context<Self>) {
        let Some(started) = self.agent.command_started.take() else {
            return;
        };
        let settings = SettingsStore::get(cx);
        let threshold = settings.terminal_long_command_seconds;
        if !settings.terminal_attention_on_long_command || threshold <= 0 {
            return;
        }
        let elapsed = started.elapsed();
        if elapsed < Duration::from_secs(threshold as u64) {
            return;
        }
        self.request_attention(cx);
        let command = self.blocks_last_command().map(|c| {
            if c.chars().count() > 80 {
                c.chars().take(79).collect::<String>() + "…"
            } else {
                c
            }
        });
        let title = if code == 0 {
            "Command finished".to_string()
        } else {
            format!("Command failed (exit {code})")
        };
        let body = command
            .into_iter()
            .chain([duration_text(elapsed)])
            .collect::<Vec<_>>()
            .join(" · ");
        self.post_notification(title, body, false, true, cx);
    }

    /// The running (or last) command's text.
    fn blocks_last_command(&self) -> Option<String> {
        self.backend.last_command_block().and_then(|b| b.command)
    }

    /// The command running in the terminal, if any.
    pub(crate) fn running_command(&self) -> Option<String> {
        if !self.command_running {
            return None;
        }
        self.backend
            .last_command_block()
            .filter(|b| b.ended_at_ms.is_none())
            .and_then(|b| b.command)
    }

    // MARK: The agent

    /// Pass a signal to the agent's state machine.
    pub(crate) fn agent_event(&mut self, event: AgentEvent, cx: &mut Context<Self>) {
        if self.agent.agent.is_none() {
            return;
        }
        let before = self.agent.machine.state();
        if self.agent.machine.handle(event.clone(), Instant::now()) {
            self.agent_state_changed(before, Some(event), cx);
        }
        self.schedule_agent_tick(cx);
    }

    /// A bell or program notification, saying whether it went to the
    /// desktop (then the agent doesn't post its own as well).
    fn agent_event_notified(&mut self, event: AgentEvent, notified: bool, cx: &mut Context<Self>) {
        self.agent.event_was_notified = notified;
        self.agent_event(event, cx);
        self.agent.event_was_notified = false;
    }

    /// An agent's hook (or `impulse status`) reported in. Starts tracking
    /// the agent if it wasn't recognized yet.
    pub(crate) fn agent_hook(
        &mut self,
        hook: AgentHook,
        agent_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.agent.agent.is_none() {
            let id = agent_id.unwrap_or("agent");
            let kind = known_agents::built_in_kind(id).cloned().unwrap_or_else(|| {
                let mut name = id.to_string();
                if let Some(first) = name.get(..1) {
                    name = first.to_uppercase() + &name[1..];
                }
                AgentKind::new(id, &name, &[], &[])
            });
            self.agent.reset_session_telemetry(true);
            self.agent.agent = Some(kind);
            self.agent.machine = AgentStateMachine::new(Instant::now());
            self.agent.from_hooks = true;
            cx.emit(AgentSignal::Changed);
        }
        self.agent_event(AgentEvent::Hook(hook), cx);
    }

    /// The agent left (its command ended or another program took over).
    pub(crate) fn end_agent(&mut self, cx: &mut Context<Self>) {
        if self.agent.agent.is_none() {
            return;
        }
        let before = self.agent.machine.state();
        let before_agent = self.agent.agent.as_ref().map(|a| a.display_name.clone());
        let pane = self.agent.id.clone();
        let cwd = self.cwd.clone();
        let exit_code = self.agent.last_exit_code;
        let last_message = self.agent.last_turn_message.clone();
        let last_tool = self.agent.last_tool.clone();
        let origin = self.agent.turn_origin.clone();
        self.agent
            .machine
            .handle(AgentEvent::Exited, Instant::now());
        self.record_turn_boundary(before, AgentState::Exited);
        crate::agents::messages::clear_task_starting(&cwd);
        let ended_label = if matches!(before, AgentState::Working | AgentState::NeedsInput)
            || self.agent.last_turn_end.is_none()
        {
            Some("exited".to_string())
        } else {
            self.agent.turn_ended_label().map(String::from)
        };
        let tracker = &mut self.agent;
        tracker.agent = None;
        tracker.from_hooks = false;
        tracker.reports_by_hook = false;
        tracker.session = None;
        tracker.status_message = None;
        let had_subagents = !tracker.subagents.is_empty();
        tracker.subagents.clear();
        if had_subagents {
            crate::agents::messages::bump_subagent_activity();
        }
        tracker.pending_hook_notes.clear();
        tracker.agy_subagents.clear();
        tracker.tick = None;
        tracker.report_wait = None;
        tracker.needs_input_timer = None;
        tracker.needs_input_notified_panes.clear();
        tracker.next_turn_origin = None;
        tracker.messaged_folders_this_turn.clear();
        tracker.called_finish_this_turn = false;
        tracker.completed_turns = 0;
        tracker.reset_session_telemetry(false);
        // Text queued for this agent isn't for whatever runs next.
        tracker.pending_text.clear();
        tracker.draft = DraftGuard::default();
        if let Some(agent) = before_agent {
            crate::agents::messages::agent_gone(&pane, &format!("{agent} quit before answering."));
            crate::agents::messages::persist_last_turn_for_folder(
                &cwd,
                SavedLastTurn {
                    last_message: last_message.clone(),
                    turn_ended: ended_label,
                    last_tool: last_tool.clone(),
                    agent: Some(agent.clone()),
                },
            );
            let detail = match exit_code {
                Some(code) => format!("{agent} exited (status {code})"),
                None => format!("{agent} exited"),
            };
            crate::agents::messages::emit_folder_event(
                AgentEventKind::AgentExited,
                &cwd,
                Some(&pane),
                Some(&agent),
                last_tool.as_deref(),
                Some(detail),
                Vec::new(),
            );
            cx.defer(move |cx| {
                crate::agents::messages::notify_followers_exited(
                    pane,
                    cwd,
                    agent,
                    before,
                    exit_code,
                    last_message,
                    last_tool,
                    origin,
                    cx,
                );
            });
        }
        crate::agents::messages::notify_lifecycle_watchers();
        cx.emit(AgentSignal::Changed);
        cx.notify();
    }

    /// Look for an agent soon after a command starts (the shell forks
    /// before it execs), then every 2 s while the command runs.
    fn start_agent_probe(&mut self, cx: &mut Context<Self>) {
        self.agent.probe = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            loop {
                if this.update(cx, |view, cx| view.probe_agent(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        }));
    }

    fn probe_agent(&mut self, cx: &mut Context<Self>) {
        // Hooks vouch for the agent while its command runs.
        if self.agent.from_hooks && self.command_running {
            return;
        }
        let shell = self.shell_pid();
        let leader = self
            .backend
            .foreground_pid()
            .filter(|pid| Some(*pid) != shell);
        let Some(leader) = leader.filter(|_| self.command_running) else {
            return self.end_agent(cx);
        };
        // The group leader, or one level down for wrappers.
        let found = std::iter::once(leader)
            .chain(crate::agents::process::children(leader))
            .find_map(|pid| {
                let details = crate::agents::process::details(pid)?;
                known_agents::match_process(&details.executable_path, &details.arguments, &[])
            });
        if found == self.agent.agent {
            return;
        }
        self.end_agent(cx);
        if let Some(found) = found {
            self.agent.reset_session_telemetry(true);
            self.agent.agent = Some(found);
            self.agent.machine = AgentStateMachine::new(Instant::now());
            cx.emit(AgentSignal::Changed);
            cx.notify();
        }
    }

    /// A turn that ended waiting for background subagents' reports
    /// (`AgentHook::AwaitingSubagents`) ends after all once none is waited
    /// for any more (`Subagents::report_deadline`) and none still runs: the
    /// agent had them some other way, within its turn.
    pub(crate) fn schedule_report_wait(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let deadline = self
            .agent
            .machine
            .awaiting_subagents()
            .then(|| self.agent.subagents.report_deadline(now))
            .flatten();
        let Some(deadline) = deadline else {
            self.agent.report_wait = None;
            return;
        };
        let wait = deadline.saturating_duration_since(now);
        self.agent.report_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |view, cx| {
                view.agent.report_wait = None;
                let subagents = &view.agent.subagents;
                if view.agent.machine.awaiting_subagents()
                    && subagents.running_count() == 0
                    && subagents.awaiting_reports(Instant::now()) == 0
                {
                    if view.agent.reports_by_hook {
                        view.agent.completed_turns += 1;
                        view.agent.last_turn_exited = false;
                        view.agent.last_turn_end = Some(TurnEnd::Finished);
                        let pane = view.agent.id.clone();
                        let folder = view.cwd.clone();
                        let agent_name = view
                            .agent
                            .agent
                            .as_ref()
                            .map(|a| a.display_name.clone())
                            .unwrap_or_else(|| "Agent".into());
                        let origin = view.agent.turn_origin.clone();
                        let last_msg = view.agent.awaiting_subagents_message.take();
                        let last_tool = view.agent.last_tool.clone();
                        let messaged = view.agent.messaged_folders_this_turn.clone();
                        let called_finish = view.agent.called_finish_this_turn;
                        crate::agents::messages::persist_last_turn_for_folder(
                            &folder,
                            SavedLastTurn {
                                last_message: last_msg.clone(),
                                turn_ended: Some("finished".into()),
                                last_tool: last_tool.clone(),
                                agent: Some(agent_name.clone()),
                            },
                        );
                        crate::agents::messages::emit_folder_event(
                            AgentEventKind::TurnFinished,
                            &folder,
                            Some(&pane),
                            Some(&agent_name),
                            last_tool.as_deref(),
                            last_msg.clone(),
                            Vec::new(),
                        );
                        cx.defer(move |cx| {
                            crate::agents::messages::complete_synthetic_stop(
                                pane,
                                folder,
                                agent_name,
                                origin,
                                last_msg,
                                last_tool,
                                messaged,
                                called_finish,
                                cx,
                            );
                        });
                    }
                    view.agent_hook(AgentHook::Stopped, None, cx);
                } else {
                    view.schedule_report_wait(cx);
                }
            });
        }));
    }

    /// Keep one timer armed for the machine's next timeout. Output pushes
    /// the deadline later many times a second; the timer only moves
    /// earlier, and when it fires early it just re-arms.
    pub(crate) fn schedule_agent_tick(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.agent.machine.next_deadline() else {
            self.agent.tick = None;
            return;
        };
        if matches!(&self.agent.tick, Some((scheduled, _)) if *scheduled <= deadline) {
            return;
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(100));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |view, cx| {
                view.agent.tick = None;
                let before = view.agent.machine.state();
                if view.agent.agent.is_some() && view.agent.machine.tick(Instant::now()) {
                    view.agent_state_changed(before, None, cx);
                }
                if view.agent.agent.is_some() {
                    view.schedule_agent_tick(cx);
                }
            });
        });
        self.agent.tick = Some((deadline, task));
    }

    /// Checkpoint the repository when a turn starts (work begins from idle
    /// or done) and when it ends (done, idle, exit). A mid-turn question
    /// (needs input) doesn't split the turn.
    fn record_turn_boundary(&self, before: AgentState, state: AgentState) {
        use AgentState::*;
        if state == Working && matches!(before, Idle | Done) {
            if let Some(agent) = &self.agent.agent {
                crate::agents::checkpoints::turn_started(
                    &self.agent.id,
                    &agent.display_name,
                    &self.cwd,
                );
            }
        } else if matches!(before, Working | NeedsInput) && matches!(state, Done | Idle | Exited) {
            crate::agents::checkpoints::turn_ended(&self.agent.id);
        }
    }

    fn agent_state_changed(
        &mut self,
        before: AgentState,
        cause: Option<AgentEvent>,
        cx: &mut Context<Self>,
    ) {
        let state = self.agent.machine.state();
        let agent_name = self
            .agent
            .agent
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_else(|| "Agent".into());
        if matches!(
            state,
            AgentState::Working | AgentState::NeedsInput | AgentState::Done
        ) || (state == AgentState::Idle
            && !crate::agents::messages::folder_has_agent_brief(&self.cwd))
        {
            crate::agents::messages::clear_task_starting(&self.cwd);
        }
        self.record_turn_boundary(before, state);

        // Turn start: entering Working from Idle or Done.
        if state == AgentState::Working && matches!(before, AgentState::Idle | AgentState::Done) {
            // Any keystrokes from before the turn started (e.g. a startup
            // folder-trust prompt before `--prompt-interactive` began) are no
            // longer an unsent draft in the prompt.
            if self.agent.draft.has_draft() {
                self.agent.draft.submitted();
                let pane = self.agent.id.clone();
                cx.defer(move |cx| crate::agents::messages::draft_sent(&pane, cx));
            }
            let origin = self.agent.next_turn_origin.take().unwrap_or_else(|| {
                if self.agent.completed_turns == 0
                    && crate::agents::messages::folder_has_agent_brief(&self.cwd)
                {
                    TurnOrigin::InitialBrief
                } else {
                    TurnOrigin::UserInteractive
                }
            });
            self.agent.turn_origin = origin;
            self.agent.messaged_folders_this_turn.clear();
            self.agent.called_finish_this_turn = false;
            self.agent.last_turn_exited = false;
            self.agent.awaiting_subagents_message = None;
            crate::agents::messages::emit_folder_event(
                AgentEventKind::TurnStarted,
                &self.cwd,
                Some(&self.agent.id),
                Some(&agent_name),
                None,
                None,
                Vec::new(),
            );
        } else if state == AgentState::Working && before == AgentState::NeedsInput {
            self.agent.needs_input_timer = None;
            self.agent.needs_input_notified_panes.clear();
            self.agent.last_permission_detail = None;
            crate::agents::messages::withdraw_followers_queued_notes(&self.cwd);
            crate::agents::messages::emit_folder_event(
                AgentEventKind::InputResolved,
                &self.cwd,
                Some(&self.agent.id),
                Some(&agent_name),
                self.agent.last_tool.as_deref(),
                None,
                Vec::new(),
            );
        }

        if state == AgentState::NeedsInput {
            let tool = self.agent.requested_tool().map(String::from);
            let detail = self
                .agent
                .last_permission_detail
                .clone()
                .or_else(|| self.agent.status_message.clone());
            crate::agents::messages::emit_folder_event(
                AgentEventKind::NeedsInput,
                &self.cwd,
                Some(&self.agent.id),
                Some(&agent_name),
                tool.as_deref(),
                detail,
                Vec::new(),
            );
            self.agent.needs_input_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NEEDS_INPUT_DEBOUNCE).await;
                let _ = this.update(cx, |view, cx| {
                    view.agent.needs_input_timer = None;
                    if view.agent.state() != Some(AgentState::NeedsInput) {
                        return;
                    }
                    let pane = view.agent.id.clone();
                    let folder = view.cwd.clone();
                    let Some(agent) = view.agent.agent.as_ref().map(|a| a.display_name.clone())
                    else {
                        return;
                    };
                    let requested = view.agent.requested_tool().map(String::from);
                    let detail = view
                        .agent
                        .last_permission_detail
                        .clone()
                        .or_else(|| view.agent.status_message.clone());
                    let already_notified = view.agent.needs_input_notified_panes.clone();
                    cx.defer(move |cx| {
                        crate::agents::messages::notify_followers_needs_input(
                            pane,
                            folder,
                            agent,
                            requested,
                            detail,
                            already_notified,
                            cx,
                        );
                    });
                });
            }));
        } else {
            self.agent.needs_input_timer = None;
            self.agent.needs_input_notified_panes.clear();
            self.agent.last_permission_detail = None;
        }

        // Only at a real turn end: a timeout's Idle may be mid-run.
        let turn_ended =
            state == AgentState::Done || (state == AgentState::Idle && cause.is_some());
        let mut non_hook_turn = None;
        if turn_ended {
            self.flush_pending_agent_text();
            // Non-hook agents don't run `apply_hook`: record their turn end here.
            if !self.agent.reports_by_hook
                && matches!(before, AgentState::Working | AgentState::NeedsInput)
            {
                self.agent.completed_turns += 1;
                self.agent.last_turn_exited = false;
                self.agent.awaiting_subagents_message = None;
                let ended = if state == AgentState::Idle {
                    TurnEnd::Interrupted
                } else {
                    TurnEnd::Finished
                };
                self.agent.last_turn_end = Some(ended.clone());
                self.agent
                    .pending_hook_notes
                    .retain(|(conv, note)| conv.is_some() || !note.starts_with("Impulse ["));
                crate::agents::messages::persist_last_turn_for_folder(
                    &self.cwd,
                    SavedLastTurn {
                        last_message: None,
                        turn_ended: self.agent.turn_ended_label().map(String::from),
                        last_tool: self.agent.last_tool.clone(),
                        agent: Some(agent_name.clone()),
                    },
                );
                if matches!(ended, TurnEnd::Finished) {
                    crate::agents::messages::emit_folder_event(
                        AgentEventKind::TurnFinished,
                        &self.cwd,
                        Some(&self.agent.id),
                        Some(&agent_name),
                        self.agent.last_tool.as_deref(),
                        None,
                        Vec::new(),
                    );
                }
                non_hook_turn = Some((
                    self.cwd.clone(),
                    agent_name.clone(),
                    self.agent.turn_origin.clone(),
                    ended,
                    None,
                    self.agent.last_tool.clone(),
                    self.agent.messaged_folders_this_turn.clone(),
                    self.agent.called_finish_this_turn,
                ));
            }
        }
        // Other agents' messages: answered first (giving `answered_senders`),
        // then follower turn-end notification and next message pump.
        {
            let pane = self.agent.id.clone();
            let reports_by_hook = self.agent.reports_by_hook;
            cx.defer(move |cx| {
                let answered_senders = crate::agents::messages::state_changed(
                    &pane,
                    before,
                    turn_ended,
                    reports_by_hook,
                    cx,
                );
                if let Some((
                    folder,
                    name_for_note,
                    origin,
                    ended,
                    last_msg,
                    last_tool,
                    messaged,
                    called_finish,
                )) = non_hook_turn
                {
                    crate::agents::messages::on_turn_completed(
                        pane,
                        folder,
                        name_for_note,
                        origin,
                        ended,
                        last_msg,
                        last_tool,
                        messaged,
                        called_finish,
                        answered_senders,
                        cx,
                    );
                }
            });
        }
        crate::agents::messages::notify_lifecycle_watchers();
        // Opt-in: the agent the user is looking at asks for input.
        if state == AgentState::NeedsInput
            && self.agent.watched
            && self.agent.composer.is_none()
            && SettingsStore::get(cx).agent_composer_auto_show
        {
            self.open_composer(cx);
        }
        if let (true, Some(agent)) = (state.wants_user(), self.agent.agent.clone()) {
            if self.agent.watched && state == AgentState::Done {
                // The user saw it finish; nothing to flag.
                self.agent
                    .machine
                    .handle(AgentEvent::Acknowledged, Instant::now());
            } else {
                self.request_attention(cx);
                // A bell or program notification that went to the desktop
                // already said so.
                let echoed = self.agent.event_was_notified
                    && matches!(
                        cause,
                        Some(AgentEvent::Bell) | Some(AgentEvent::Notification(_))
                    );
                if !echoed {
                    let title = headline(&agent.display_name, state, cause.as_ref());
                    let body = self.display_title();
                    self.post_notification(title, body, false, true, cx);
                }
            }
        }
        cx.emit(AgentSignal::Changed);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headlines_say_what_the_agent_wants() {
        assert_eq!(
            headline("Claude Code", AgentState::NeedsInput, None),
            "Claude Code needs your input"
        );
        assert_eq!(
            headline("Codex", AgentState::Done, Some(&AgentEvent::Bell)),
            "Codex finished"
        );
        let failed = AgentEvent::Hook(AgentHook::Failed("rate limited".into()));
        assert_eq!(
            headline("Claude Code", AgentState::Done, Some(&failed)),
            "Claude Code stopped: rate limited"
        );
        let failed = AgentEvent::Hook(AgentHook::Failed(String::new()));
        assert_eq!(
            headline("Claude Code", AgentState::Done, Some(&failed)),
            "Claude Code stopped on an error"
        );
    }

    #[test]
    fn durations_read_like_the_swift_app() {
        assert_eq!(duration_text(Duration::from_secs(8)), "8s");
        assert_eq!(duration_text(Duration::from_secs(125)), "2m 05s");
        assert_eq!(duration_text(Duration::from_secs(3720)), "1h 02m");
    }

    #[test]
    fn terminal_ids_look_like_uuids() {
        let tracker = AgentTracker::default();
        let parts: Vec<&str> = tracker.id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert_eq!(tracker.short_id(), parts[0].to_lowercase());
        assert_eq!(tracker.state(), None);
    }

    #[test]
    fn urgency_orders_the_inbox() {
        let mut states = vec![
            AgentState::Idle,
            AgentState::Done,
            AgentState::NeedsInput,
            AgentState::Working,
        ];
        states.sort_by_key(|s| std::cmp::Reverse(urgency(*s)));
        assert_eq!(
            states,
            vec![
                AgentState::NeedsInput,
                AgentState::Done,
                AgentState::Working,
                AgentState::Idle
            ]
        );
    }

    #[test]
    fn reset_session_telemetry_clears_stale_turn_fields() {
        let mut tracker = AgentTracker::default();
        tracker.last_turn_message = Some("old reply".into());
        tracker.awaiting_subagents_message = Some("pending reply".into());
        tracker.last_turn_end = Some(TurnEnd::Finished);
        tracker.last_turn_exited = true;
        tracker.last_tool = Some("Bash".into());
        tracker.last_permission_detail = Some("rm -rf".into());
        tracker.shared_file_notes.insert("src/main.rs".into());
        tracker.turn_origin = TurnOrigin::AgentMessage("pane-1".into());
        tracker.next_turn_origin = Some(TurnOrigin::InitialBrief);

        // On attach with a queued InitialBrief, preserve turn_origin if set
        // while clearing stale telemetry from any prior agent.
        tracker.reset_session_telemetry(true);
        assert_eq!(tracker.last_turn_message, None);
        assert_eq!(tracker.awaiting_subagents_message, None);
        assert_eq!(tracker.last_turn_end, None);
        assert!(!tracker.last_turn_exited);
        assert_eq!(tracker.last_tool, None);
        assert_eq!(tracker.last_permission_detail, None);
        assert!(tracker.shared_file_notes.is_empty());

        // On end_agent (`preserve_pending_origin = false`), turn_origin also resets.
        tracker.reset_session_telemetry(false);
        assert_eq!(tracker.turn_origin, TurnOrigin::UserInteractive);
    }
}
