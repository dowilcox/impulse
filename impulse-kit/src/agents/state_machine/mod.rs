//! Tracks what a coding agent in a terminal is doing (working, waiting on
//! the user, finished) from the signals a terminal can see. Hooks (when the
//! agent is set up to call Impulse) are authoritative; without them the
//! machine combines progress reports (OSC 9;4), notifications, bells, and
//! how output flows relative to the user's typing. Even with hooks, a turn
//! or question dismissed with Esc never reports that it stopped: an agent
//! that spins its title (Claude Code's ◐/◑) stopped working when the
//! spinner stopped and no report followed; otherwise a long silence ends
//! it. State reported with `impulse status` is left alone.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    /// Running, nothing asked of it yet (or its result was seen).
    Idle,
    Working,
    /// Blocked on the user mid-turn (a permission prompt, a question).
    NeedsInput,
    /// Finished a turn the user hasn't looked at yet.
    Done,
    Exited,
}

impl AgentState {
    /// Whether the user is wanted.
    pub fn wants_user(self) -> bool {
        matches!(self, AgentState::NeedsInput | AgentState::Done)
    }
}

/// What an agent reported through its hooks (Claude Code hooks, Codex
/// notify, the `impulse` CLI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentHook {
    SessionStarted,
    /// A conversation started lazily as a turn begins (Antigravity's
    /// `SessionStart`): activates hooks and clears `Done -> Idle` (or
    /// confirms `Idle`) without interrupting `Working`.
    ConversationStarted,
    /// The session ended (`SessionEnd` without `clear`): the agent exited.
    SessionEnded,
    PromptSubmitted,
    /// A permission/input prompt opened immediately (`PermissionRequest`),
    /// naming the requested tool when known.
    PermissionRequested(Option<String>),
    /// A tool finished (named, when the hook says). The answer to a pending
    /// approval, even one given without Return; otherwise no change.
    UsedTool(Option<String>),
    Stopped,
    /// The user stopped the turn (Esc): back to idle with nothing to flag,
    /// as when Claude Code's hooks fall silent after one.
    Interrupted,
    /// A question asked outside a turn (one of Pi's extensions asking at
    /// start-up, before its first prompt goes) was answered: back to idle,
    /// or to the turn the prompt then starts.
    Answered,
    /// The turn ended with subagents still running in the background: the
    /// agent takes another turn when they finish, so it's still working.
    AwaitingSubagents,
    /// The turn ended on an error (Claude Code's StopFailure: a rate limit,
    /// an overloaded API, ...), described when the hook says.
    Failed(String),
    Notification(String),
    /// What `impulse status` reported, kept until the next report.
    Status(AgentState),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    /// The program wrote to the terminal.
    Output,
    /// The user typed into the program.
    Keystroke,
    /// The user pressed Return (sent a prompt or answered a question).
    Submit,
    /// OSC 9;4 progress shown (true) or cleared (false).
    Progress(bool),
    Title(String),
    /// A desktop-notification request (OSC 9/777/99), title and body joined.
    Notification(String),
    Bell,
    Hook(AgentHook),
    /// The user looked at the pane: a finished turn has been seen.
    Acknowledged,
    Exited,
}

#[derive(Clone, Debug)]
pub struct AgentStateMachine {
    state: AgentState,
    /// When `state` last changed.
    since: Instant,

    /// Output must keep coming this long (a spinner, streaming text) before
    /// it counts as working...
    pub streak_to_work: Duration,
    /// ...and gaps longer than this end a streak.
    pub streak_gap: Duration,
    /// Output right after a keystroke is just echo.
    pub echo_window: Duration,
    /// Working with no output for this long means the turn ended.
    pub silence_to_done: Duration,
    /// With progress reports, wait this long before trusting silence.
    pub silence_with_progress: Duration,
    /// With hooks, which report the end of a turn, this long without output
    /// or a report means the turn was interrupted (Esc sends no Stop).
    pub silence_with_hooks: Duration,
    /// ...and this long means a question was dismissed. Much longer: one
    /// left unanswered while you're away should still say it needs you.
    pub silence_while_asking: Duration,
    /// With hooks, a title spinner that stopped this long ago without a
    /// report means the turn was interrupted. Longer than Claude Code waits
    /// (6 s) before it reports a permission prompt, which stops it too.
    pub silence_after_spinner: Duration,

    last_output: Option<Instant>,
    last_hook: Option<Instant>,
    streak_start: Option<Instant>,
    last_keystroke: Option<Instant>,
    progress_active: bool,
    saw_progress: bool,
    hooks_active: bool,
    /// The state came from `impulse status`, which reports its own changes.
    reported_by_status: bool,
    /// The tool the pending permission request names ("...to use Bash").
    requested_tool: Option<String>,
    /// Whether the title starts with a spinner now...
    title_spins: bool,
    /// ...and when it last stopped, while it's stopped. Output (a redrawn
    /// prompt, the user typing the next one) then says nothing about work.
    spinner_stopped: Option<Instant>,
    /// A timeout ended the turn while the spinner was stopped: the spinner
    /// starting again (a question that sent no report was answered) means
    /// the agent went on.
    ended_by_spinner: bool,
    /// The turn ended waiting for subagents in the background: the agent
    /// sits at its prompt (no spinner, maybe a reminder that it's waiting
    /// for input) while they work.
    awaiting_subagents: bool,
    /// The state is what the agent itself reported (a hook, a status
    /// report), not a guess from silence, a stopped spinner, a bell or the
    /// starting default. An Idle or Done that's only guessed may be a
    /// question no hook announced, which a Return would answer.
    reported: bool,
}

fn seconds(value: f64) -> Duration {
    Duration::from_secs_f64(value)
}

/// `later - earlier`, or zero when `later` comes first.
fn elapsed(later: Instant, earlier: Instant) -> Duration {
    later.saturating_duration_since(earlier)
}

impl AgentStateMachine {
    pub fn new(now: Instant) -> Self {
        Self {
            state: AgentState::Idle,
            since: now,
            streak_to_work: seconds(1.5),
            streak_gap: seconds(0.6),
            echo_window: seconds(1.0),
            silence_to_done: seconds(5.0),
            silence_with_progress: seconds(120.0),
            silence_with_hooks: seconds(300.0),
            silence_while_asking: seconds(1800.0),
            silence_after_spinner: seconds(8.0),
            last_output: None,
            last_hook: None,
            streak_start: None,
            last_keystroke: None,
            progress_active: false,
            saw_progress: false,
            hooks_active: false,
            reported_by_status: false,
            requested_tool: None,
            title_spins: false,
            spinner_stopped: None,
            ended_by_spinner: false,
            awaiting_subagents: false,
            reported: false,
        }
    }

    pub fn state(&self) -> AgentState {
        self.state
    }

    /// At its prompt (Idle or Done) by the agent's own report: only then is
    /// it known that no question is open, so text typed in can be sent
    /// with Return. One reached by a timeout, or never reported, may sit on
    /// an approval prompt.
    pub fn ready_reported(&self) -> bool {
        self.reported && matches!(self.state, AgentState::Idle | AgentState::Done)
    }

    /// When `state` last changed.
    pub fn since(&self) -> Instant {
        self.since
    }

    /// Working only because subagents run in the background.
    pub fn awaiting_subagents(&self) -> bool {
        self.state == AgentState::Working && self.awaiting_subagents
    }

    /// The tool the current permission prompt is asking to run, while the
    /// agent is in [`AgentState::NeedsInput`].
    pub fn requested_tool(&self) -> Option<&str> {
        (self.state == AgentState::NeedsInput)
            .then_some(self.requested_tool.as_deref())
            .flatten()
    }

    /// Note that a hook arrived (for example from a subagent whose events
    /// don't change the parent's state) so `silence_with_hooks` counts from
    /// `now` without changing `state` or clearing `awaiting_subagents`.
    pub fn touch_hook(&mut self, now: Instant) {
        self.last_hook = Some(now);
    }

    /// Output this soon after a keystroke is its echo.
    fn is_echo(&self, now: Instant) -> bool {
        self.last_keystroke
            .is_some_and(|keystroke| elapsed(now, keystroke) < self.echo_window)
    }

    /// Apply an event. Returns true when `state` changed.
    pub fn handle(&mut self, event: AgentEvent, now: Instant) -> bool {
        // What a hook says the agent is at, even when it's no change (the
        // default Idle confirmed by SessionStart).
        let says = matches!(
            &event,
            AgentEvent::Hook(
                AgentHook::SessionStarted
                    | AgentHook::ConversationStarted
                    | AgentHook::PermissionRequested(_)
                    | AgentHook::Stopped
                    | AgentHook::Failed(_)
                    | AgentHook::Interrupted
                    | AgentHook::Answered
                    | AgentHook::Status(_)
            )
        );
        let from_hook = matches!(event, AgentEvent::Hook(_));
        let acknowledged = event == AgentEvent::Acknowledged;
        let changed = self.apply(event, now);
        if self.state != AgentState::Exited {
            if says || (changed && from_hook) {
                self.reported = true;
            } else if changed && !acknowledged {
                self.reported = false;
            }
        }
        changed
    }

    fn apply(&mut self, event: AgentEvent, now: Instant) -> bool {
        if self.state == AgentState::Exited
            && !matches!(
                event,
                AgentEvent::Exited
                    | AgentEvent::Hook(AgentHook::SessionStarted | AgentHook::ConversationStarted)
            )
        {
            return false;
        }
        match event {
            AgentEvent::Exited => self.transition(AgentState::Exited, now),

            AgentEvent::Hook(hook) => {
                self.hooks_active = true;
                self.last_hook = Some(now);
                self.reported_by_status = false;
                if !matches!(hook, AgentHook::UsedTool(_) | AgentHook::Notification(_)) {
                    self.awaiting_subagents = false;
                }
                match hook {
                    AgentHook::SessionStarted => self.transition(AgentState::Idle, now),
                    AgentHook::ConversationStarted => {
                        matches!(self.state, AgentState::Done | AgentState::Exited)
                            && self.transition(AgentState::Idle, now)
                    }
                    AgentHook::SessionEnded => self.transition(AgentState::Exited, now),
                    AgentHook::AwaitingSubagents => {
                        let changed = self.transition(AgentState::Working, now);
                        self.awaiting_subagents = true;
                        changed
                    }
                    AgentHook::PromptSubmitted => self.transition(AgentState::Working, now),
                    AgentHook::PermissionRequested(tool) => {
                        let cleaned = tool.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                        if self.state != AgentState::NeedsInput || cleaned.is_some() {
                            self.requested_tool = cleaned;
                        }
                        self.transition(AgentState::NeedsInput, now)
                    }
                    AgentHook::Stopped | AgentHook::Failed(_) => {
                        self.transition(AgentState::Done, now)
                    }
                    AgentHook::Interrupted => self.transition(AgentState::Idle, now),
                    AgentHook::Answered => {
                        self.state == AgentState::NeedsInput
                            && self.transition(AgentState::Idle, now)
                    }
                    AgentHook::UsedTool(tool) => {
                        // Tools also run in parallel subagents and after Stop
                        // (background tasks): only the one that was waiting
                        // for approval answers it.
                        if self.state != AgentState::NeedsInput {
                            return false;
                        }
                        if let (Some(tool), Some(requested)) = (&tool, &self.requested_tool) {
                            if !requested.eq_ignore_ascii_case(tool) {
                                return false;
                            }
                        }
                        self.transition(AgentState::Working, now)
                    }
                    AgentHook::Notification(text) => {
                        if is_permission_request(&text) {
                            return self.ask(&text, now);
                        }
                        // Other notifications end a turn only while one
                        // runs: Claude Code's "waiting for your input"
                        // reminder comes long after it finished, or while
                        // its subagents work.
                        self.state == AgentState::Working
                            && !self.awaiting_subagents
                            && self.transition(AgentState::Done, now)
                    }
                    AgentHook::Status(reported) => {
                        self.reported_by_status = true;
                        self.requested_tool = None;
                        self.transition(reported, now)
                    }
                }
            }

            AgentEvent::Acknowledged => {
                self.state == AgentState::Done && self.transition(AgentState::Idle, now)
            }

            AgentEvent::Submit => {
                self.last_keystroke = Some(now);
                self.streak_start = None;
                self.transition(AgentState::Working, now)
            }

            AgentEvent::Keystroke => {
                self.last_keystroke = Some(now);
                self.streak_start = None;
                false
            }

            AgentEvent::Progress(active) => {
                self.saw_progress = true;
                self.progress_active = active;
                if self.hooks_active {
                    return false;
                }
                if active {
                    return self.transition(AgentState::Working, now);
                }
                self.state == AgentState::Working && self.transition(AgentState::Done, now)
            }

            AgentEvent::Notification(text) => {
                if is_permission_request(&text) {
                    return self.ask(&text, now);
                }
                if self.hooks_active {
                    return false;
                }
                matches!(self.state, AgentState::Working | AgentState::Idle)
                    && self.transition(AgentState::Done, now)
            }

            AgentEvent::Bell => {
                !self.hooks_active
                    && self.state == AgentState::Working
                    && self.transition(AgentState::Done, now)
            }

            AgentEvent::Title(title) => {
                let spinning = is_spinner(title.chars().next());
                if spinning {
                    self.spinner_stopped = None;
                } else if self.title_spins {
                    self.spinner_stopped = Some(now);
                }
                self.title_spins = spinning;
                if !spinning {
                    return false;
                }
                if self.hooks_active {
                    // Hooks report turns; the spinner tells what they
                    // don't: a question was answered (Claude Code's spinner
                    // stops while it asks).
                    let resumes = self.state == AgentState::NeedsInput
                        || (self.state == AgentState::Idle && self.ended_by_spinner);
                    return !self.reported_by_status
                        && resumes
                        && self.transition(AgentState::Working, now);
                }
                if self.is_echo(now) {
                    return false;
                }
                self.state != AgentState::Working && self.transition(AgentState::Working, now)
            }

            AgentEvent::Output => {
                let changed = self.output(now);
                self.last_output = Some(now);
                changed
            }
        }
    }

    fn output(&mut self, now: Instant) -> bool {
        if self.is_echo(now) {
            self.streak_start = None;
            return false;
        }
        let continues = self.streak_start.is_some()
            && self
                .last_output
                .is_some_and(|last| elapsed(now, last) <= self.streak_gap);
        if !continues {
            self.streak_start = Some(now);
        }
        let Some(streak_start) = self.streak_start else {
            return false;
        };
        if self.hooks_active
            || self.saw_progress
            || matches!(self.state, AgentState::Working | AgentState::NeedsInput)
            || elapsed(now, streak_start) < self.streak_to_work
        {
            return false;
        }
        self.transition(AgentState::Working, now)
    }

    /// Evaluate timeouts. Returns true when `state` changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.next_deadline() else {
            return false;
        };
        if now < deadline {
            return false;
        }
        self.progress_active = false;
        // With hooks, a turn that finished would have said so: this one (or
        // its question) was dismissed, by the user, so there's nothing to
        // flag.
        let next = if self.hooks_active {
            AgentState::Idle
        } else {
            AgentState::Done
        };
        let changed = self.transition(next, now);
        self.ended_by_spinner = self.hooks_active && self.spinner_stopped.is_some();
        // A guess: the turn may have ended on a question no hook announced.
        self.reported = false;
        changed
    }

    /// When `tick` next needs to run, if ever.
    pub fn next_deadline(&self) -> Option<Instant> {
        match self.state {
            AgentState::Working if self.reported_by_status => None,
            // The spinner stopped with the turn; silence still ends it.
            AgentState::Working if self.awaiting_subagents => {
                Some(self.quiet_since() + self.silence_with_hooks)
            }
            AgentState::Working => {
                if let Some(stopped) = self.spinner_stopped {
                    let stopped_since = stopped
                        .max(self.last_hook.unwrap_or(self.since))
                        .max(self.since);
                    let limit = if self.hooks_active {
                        self.silence_after_spinner
                    } else {
                        self.silence_to_done
                    };
                    return Some(stopped_since + limit);
                }
                let limit = if self.hooks_active {
                    self.silence_with_hooks
                } else if self.progress_active || self.saw_progress {
                    self.silence_with_progress
                } else {
                    self.silence_to_done
                };
                Some(self.quiet_since() + limit)
            }
            AgentState::NeedsInput if self.hooks_active && !self.reported_by_status => {
                Some(self.quiet_since() + self.silence_while_asking)
            }
            _ => None,
        }
    }

    /// Silence counts from the last output or hook report, or from when work
    /// started if that's later.
    fn quiet_since(&self) -> Instant {
        self.last_output
            .unwrap_or(self.since)
            .max(self.last_hook.unwrap_or(self.since))
            .max(self.since)
    }

    fn ask(&mut self, text: &str, now: Instant) -> bool {
        let parsed = requested_tool(text);
        if self.state != AgentState::NeedsInput || parsed.is_some() {
            self.requested_tool = parsed;
        }
        self.transition(AgentState::NeedsInput, now)
    }

    fn transition(&mut self, next: AgentState, now: Instant) -> bool {
        if next == self.state {
            return false;
        }
        self.state = next;
        self.since = now;
        self.ended_by_spinner = false;
        self.awaiting_subagents = false;
        if next != AgentState::Working {
            self.streak_start = None;
        }
        if next != AgentState::NeedsInput {
            self.requested_tool = None;
        }
        true
    }
}

/// "Claude needs your permission to use Bash", "Allow edit?", ...
pub fn is_permission_request(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "permission",
        "approve",
        "approval",
        "allow ",
        "confirm",
        "needs your input",
        "question",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// The tool a permission request names: "Claude needs your permission to
/// use Bash" gives "Bash".
pub fn requested_tool(text: &str) -> Option<String> {
    let start = text.to_ascii_lowercase().find("to use ")? + "to use ".len();
    let name: String = text[start..]
        .chars()
        .take_while(|&c| !c.is_whitespace() && !".,?!:;".contains(c))
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Spinner glyphs agents put at the front of the title while they work:
/// braille dots, or Claude Code's ◐ ◓ ◑ ◒ (✳ when it's not working).
pub fn is_spinner(c: Option<char>) -> bool {
    c.is_some_and(|c| {
        ('\u{2801}'..='\u{28FF}').contains(&c) || ('\u{25D0}'..='\u{25D3}').contains(&c)
    })
}

#[cfg(test)]
mod tests;
