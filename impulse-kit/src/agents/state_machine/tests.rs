use super::*;
use crate::agents::hook_events;

struct Clock(Instant);

impl Clock {
    fn at(&self, seconds: f64) -> Instant {
        self.0 + Duration::from_millis((seconds * 1000.0).round() as u64)
    }
}

fn clock() -> Clock {
    Clock(Instant::now())
}

/// Output events every 100 ms over a span, both ends included.
fn stream(machine: &mut AgentStateMachine, clock: &Clock, from: f64, to: f64) {
    let (start, end) = ((from * 10.0).round() as u64, (to * 10.0).round() as u64);
    for tenth in start..=end {
        machine.handle(AgentEvent::Output, clock.at(tenth as f64 / 10.0));
    }
}

fn hook(machine: &mut AgentStateMachine, hook: AgentHook, at: Instant) -> bool {
    machine.handle(AgentEvent::Hook(hook), at)
}

fn notification(text: &str) -> AgentHook {
    AgentHook::Notification(text.into())
}

fn title(text: &str) -> AgentEvent {
    AgentEvent::Title(text.into())
}

#[test]
fn only_a_reported_prompt_counts_as_ready() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    // The starting Idle is a default, not a report.
    assert_eq!(machine.state(), AgentState::Idle);
    assert!(!machine.ready_reported());
    assert!(hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0)));
    assert!(hook(&mut machine, AgentHook::Stopped, c.at(2.0)));
    assert!(machine.ready_reported());
    // Acknowledging keeps what was known.
    assert!(machine.handle(AgentEvent::Acknowledged, c.at(3.0)));
    assert!(machine.ready_reported());

    // A turn ended by silence (a question no hook announced) is a guess.
    assert!(hook(&mut machine, AgentHook::PromptSubmitted, c.at(4.0)));
    assert!(machine.tick(c.at(4.0 + 400.0)));
    assert_eq!(machine.state(), AgentState::Idle);
    assert!(!machine.ready_reported());

    // SessionStarted confirms the default Idle without changing it.
    let mut fresh = AgentStateMachine::new(c.at(0.0));
    assert!(!hook(&mut fresh, AgentHook::SessionStarted, c.at(1.0)));
    assert!(fresh.ready_reported());

    // Without hooks every Idle or Done is a guess.
    let mut plain = AgentStateMachine::new(c.at(0.0));
    stream(&mut plain, &c, 1.0, 3.0);
    assert_eq!(plain.state(), AgentState::Working);
    assert!(plain.handle(AgentEvent::Bell, c.at(3.5)));
    assert_eq!(plain.state(), AgentState::Done);
    assert!(!plain.ready_reported());
}

#[test]
fn submitting_a_prompt_starts_work_and_silence_ends_it() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    assert_eq!(machine.state(), AgentState::Idle);
    machine.handle(AgentEvent::Submit, c.at(1.0));
    assert_eq!(machine.state(), AgentState::Working);
    stream(&mut machine, &c, 1.2, 6.0);
    assert!(!machine.tick(c.at(8.0)));
    assert_eq!(machine.next_deadline(), Some(c.at(11.0)));
    assert!(machine.tick(c.at(11.1)));
    assert_eq!(machine.state(), AgentState::Done);
    assert_eq!(machine.since(), c.at(11.1));
    // Looking at it clears "done".
    machine.handle(AgentEvent::Acknowledged, c.at(12.0));
    assert_eq!(machine.state(), AgentState::Idle);
}

#[test]
fn sustained_output_without_typing_means_working() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    stream(&mut machine, &c, 1.0, 2.0);
    assert_eq!(
        machine.state(),
        AgentState::Idle,
        "a short burst isn't work"
    );
    stream(&mut machine, &c, 2.1, 3.0);
    assert_eq!(machine.state(), AgentState::Working);
}

#[test]
fn echo_of_typing_is_not_work() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    let mut t = 1.0;
    while t < 5.0 {
        machine.handle(AgentEvent::Keystroke, c.at(t));
        machine.handle(AgentEvent::Output, c.at(t + 0.05));
        t += 0.3;
    }
    assert_eq!(machine.state(), AgentState::Idle);
}

#[test]
fn progress_reports_are_trusted_over_silence() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    machine.handle(AgentEvent::Progress(true), c.at(1.0));
    assert_eq!(machine.state(), AgentState::Working);
    assert!(!machine.tick(c.at(30.0)), "long thinking without output");
    machine.handle(AgentEvent::Progress(false), c.at(40.0));
    assert_eq!(machine.state(), AgentState::Done);
    // Later output alone doesn't restart work once progress is known.
    stream(&mut machine, &c, 41.0, 45.0);
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn permission_notifications_need_input_others_finish() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    machine.handle(AgentEvent::Submit, c.at(1.0));
    machine.handle(
        AgentEvent::Notification("Claude needs your permission to use Bash".into()),
        c.at(2.0),
    );
    assert_eq!(machine.state(), AgentState::NeedsInput);
    // Output while waiting (the prompt redraws) keeps it waiting.
    stream(&mut machine, &c, 2.5, 5.0);
    assert_eq!(machine.state(), AgentState::NeedsInput);
    machine.handle(AgentEvent::Submit, c.at(6.0));
    assert_eq!(machine.state(), AgentState::Working);
    machine.handle(
        AgentEvent::Notification("Claude is waiting for your input".into()),
        c.at(9.0),
    );
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn bell_ends_a_turn() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    machine.handle(AgentEvent::Bell, c.at(1.0));
    assert_eq!(machine.state(), AgentState::Idle);
    machine.handle(AgentEvent::Submit, c.at(2.0));
    machine.handle(AgentEvent::Bell, c.at(3.0));
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn spinner_titles_mean_working() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    machine.handle(title("✳ Claude Code"), c.at(1.0));
    assert_eq!(machine.state(), AgentState::Idle);
    machine.handle(title("⠋ Refactoring parser"), c.at(2.0));
    assert_eq!(machine.state(), AgentState::Working);

    // Claude Code's own spinner; it stopping ends the turn even while
    // the user types the next prompt.
    let mut claude = AgentStateMachine::new(c.at(0.0));
    claude.handle(title("◐ Refactoring parser"), c.at(1.0));
    assert_eq!(claude.state(), AgentState::Working);
    claude.handle(title("✳ Refactoring parser"), c.at(3.0));
    claude.handle(AgentEvent::Keystroke, c.at(4.0));
    claude.handle(AgentEvent::Output, c.at(4.05));
    assert_eq!(claude.next_deadline(), Some(c.at(8.0)));
    claude.tick(c.at(8.0));
    assert_eq!(claude.state(), AgentState::Done);
}

#[test]
fn hooks_override_heuristics() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::SessionStarted, c.at(0.5));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    assert_eq!(machine.state(), AgentState::Working);
    // Heuristics are ignored once hooks report.
    machine.handle(AgentEvent::Bell, c.at(2.0));
    assert!(!machine.tick(c.at(100.0)));
    assert_eq!(
        machine.next_deadline(),
        Some(c.at(301.0)),
        "only a long silence ends a turn"
    );
    assert_eq!(machine.state(), AgentState::Working);
    hook(
        &mut machine,
        notification("Claude needs your permission to use Edit"),
        c.at(101.0),
    );
    assert_eq!(machine.state(), AgentState::NeedsInput);
    hook(&mut machine, AgentHook::Stopped, c.at(120.0));
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn an_api_error_ends_the_turn() {
    assert_eq!(
        hook_events::hook(
            Some("claude"),
            "StopFailure",
            None,
            Some("API Error: Rate limit reached")
        ),
        Some(AgentHook::Failed("API Error: Rate limit reached".into()))
    );
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(
        &mut machine,
        AgentHook::Failed("API Error: Rate limit reached".into()),
        c.at(5.0),
    );
    assert_eq!(
        machine.state(),
        AgentState::Done,
        "flagged like a finished turn"
    );
    assert_eq!(machine.next_deadline(), None);
}

#[test]
fn pi_extension_events_drive_the_state() {
    let event = |name: &str, tool: Option<&str>, message: Option<&str>| {
        hook_events::hook(Some("pi"), name, tool, message)
    };
    assert_eq!(
        event("ProjectTrust", None, None),
        None,
        "the trust question changes nothing"
    );
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    // A turn whose merge Impulse asks about, then one an error ends.
    let turns = [
        ("SessionStart", None),
        ("UserPromptSubmit", None),
        ("prompt.start", Some("Impulse asks before this merge")),
        ("prompt.end", None),
        ("Stop", None),
        ("UserPromptSubmit", None),
        ("StopFailure", Some("429 rate limited")),
    ];
    let mut states = Vec::new();
    for (offset, (name, message)) in turns.into_iter().enumerate() {
        hook(
            &mut machine,
            event(name, None, message).unwrap(),
            c.at(offset as f64),
        );
        states.push(machine.state());
    }
    use AgentState::*;
    assert_eq!(
        states,
        [Idle, Working, NeedsInput, Working, Done, Working, Done]
    );

    // A question at start-up (an extension asking before the first
    // prompt goes) needs the user until it's answered, then the agent
    // is idle, or works on that prompt.
    let mut machine = AgentStateMachine::new(c.at(0.0));
    let start = [
        ("SessionStart", None),
        ("prompt.start", Some("Allow project MCP server?")),
        ("prompt.closed", None),
        ("UserPromptSubmit", None),
        ("prompt.closed", None),
    ];
    let mut states = Vec::new();
    for (offset, (name, message)) in start.into_iter().enumerate() {
        hook(
            &mut machine,
            event(name, None, message).unwrap(),
            c.at(offset as f64),
        );
        states.push(machine.state());
    }
    assert_eq!(states, [Idle, NeedsInput, Idle, Working, Working]);
}

#[test]
fn antigravity_hooks_drive_the_state() {
    let event = |name: &str, invocation: Option<u64>, termination: Option<&str>| {
        hook_events::hook_with(
            Some("agy"),
            name,
            None,
            None,
            hook_events::Details {
                invocation,
                termination,
            },
        )
    };
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    // A turn with two tool calls, one stopped with Esc, and one an
    // error ends.
    let turns = [
        ("SessionStart", None, None),
        ("PreInvocation", Some(0), None),
        ("PostToolUse", None, None),
        ("PreInvocation", Some(1), None),
        ("PreInvocation", Some(2), None),
        ("Stop", None, Some("NO_TOOL_CALL")),
        ("PreInvocation", Some(0), None),
        ("Stop", None, Some("USER_CANCELED")),
        ("PreInvocation", Some(0), None),
        ("Stop", None, Some("ERROR")),
    ];
    let mut states = Vec::new();
    for (offset, (name, invocation, termination)) in turns.into_iter().enumerate() {
        hook(
            &mut machine,
            event(name, invocation, termination).unwrap(),
            c.at(offset as f64),
        );
        states.push(machine.state());
    }
    use AgentState::*;
    assert_eq!(
        states,
        [Idle, Working, Working, Working, Working, Done, Working, Idle, Working, Done]
    );
}

#[test]
fn antigravity_lazy_session_start_does_not_split_first_turn() {
    let c = clock();

    // Interactive first prompt: Submit starts Working, SessionStart arrives
    // 100 ms later as the conversation is created lazily, then PreInvocation(0).
    let mut interactive = AgentStateMachine::new(c.at(0.0));
    assert!(interactive.handle(AgentEvent::Submit, c.at(1.0)));
    assert_eq!(interactive.state(), AgentState::Working);
    assert!(!hook(
        &mut interactive,
        AgentHook::ConversationStarted,
        c.at(1.1)
    ));
    assert_eq!(interactive.state(), AgentState::Working);
    assert!(!hook(
        &mut interactive,
        AgentHook::PromptSubmitted,
        c.at(1.2)
    ));
    assert_eq!(interactive.state(), AgentState::Working);
    assert!(hook(&mut interactive, AgentHook::Stopped, c.at(5.0)));
    assert_eq!(interactive.state(), AgentState::Done);
    assert!(interactive.ready_reported());

    // --prompt-interactive= with pre-hook Output streak triggering Working.
    let mut streamed = AgentStateMachine::new(c.at(0.0));
    stream(&mut streamed, &c, 0.0, 2.0);
    assert_eq!(streamed.state(), AgentState::Working);
    assert!(!hook(
        &mut streamed,
        AgentHook::ConversationStarted,
        c.at(2.1)
    ));
    assert_eq!(streamed.state(), AgentState::Working);
    assert!(!hook(&mut streamed, AgentHook::PromptSubmitted, c.at(2.2)));
    assert_eq!(streamed.state(), AgentState::Working);
    assert!(hook(&mut streamed, AgentHook::Stopped, c.at(4.0)));
    assert_eq!(streamed.state(), AgentState::Done);

    // --prompt-interactive= with a pre-hook spinning title triggering Working.
    let mut spun = AgentStateMachine::new(c.at(0.0));
    assert!(spun.handle(title("⠋ Starting"), c.at(0.5)));
    assert_eq!(spun.state(), AgentState::Working);
    assert!(!hook(&mut spun, AgentHook::ConversationStarted, c.at(0.6)));
    assert_eq!(spun.state(), AgentState::Working);
    assert!(!hook(&mut spun, AgentHook::PromptSubmitted, c.at(0.7)));
    assert!(hook(&mut spun, AgentHook::Stopped, c.at(3.0)));
    assert_eq!(spun.state(), AgentState::Done);

    // Idle --resume / fast SessionStart: stays Idle and marks ready_reported.
    let mut resumed = AgentStateMachine::new(c.at(0.0));
    assert!(!resumed.ready_reported());
    assert!(!hook(
        &mut resumed,
        AgentHook::ConversationStarted,
        c.at(0.5)
    ));
    assert_eq!(resumed.state(), AgentState::Idle);
    assert!(resumed.ready_reported());
    assert!(hook(&mut resumed, AgentHook::PromptSubmitted, c.at(2.0)));
    assert_eq!(resumed.state(), AgentState::Working);

    // Second lazy conversation after Done: Submit -> Working -> ConversationStarted
    // stays Working; ConversationStarted directly from Done clears Done -> Idle.
    let mut second = AgentStateMachine::new(c.at(0.0));
    assert!(hook(&mut second, AgentHook::PromptSubmitted, c.at(1.0)));
    assert!(hook(&mut second, AgentHook::Stopped, c.at(2.0)));
    assert_eq!(second.state(), AgentState::Done);
    assert!(second.handle(AgentEvent::Submit, c.at(3.0)));
    assert_eq!(second.state(), AgentState::Working);
    assert!(!hook(
        &mut second,
        AgentHook::ConversationStarted,
        c.at(3.1)
    ));
    assert_eq!(second.state(), AgentState::Working);
    assert!(!hook(&mut second, AgentHook::PromptSubmitted, c.at(3.2)));
    assert!(hook(&mut second, AgentHook::Stopped, c.at(5.0)));
    assert_eq!(second.state(), AgentState::Done);

    assert!(hook(&mut second, AgentHook::ConversationStarted, c.at(6.0)));
    assert_eq!(second.state(), AgentState::Idle);
    assert!(second.ready_reported());

    // Regression: Claude Code's SessionStarted still transitions Working -> Idle
    // (e.g. /clear or slow boot output tripping heuristics before the prompt).
    let mut claude = AgentStateMachine::new(c.at(0.0));
    stream(&mut claude, &c, 0.0, 2.0);
    assert_eq!(claude.state(), AgentState::Working);
    assert!(hook(&mut claude, AgentHook::SessionStarted, c.at(2.1)));
    assert_eq!(claude.state(), AgentState::Idle);
    assert!(claude.ready_reported());
}

#[test]
fn opencode_plugin_events_drive_the_state() {
    let event = |name: &str, tool: Option<&str>, message: Option<&str>| {
        hook_events::hook(Some("opencode"), name, tool, message)
    };
    assert_eq!(event("start", None, None), Some(AgentHook::SessionStarted));
    assert_eq!(
        event("session.start", None, None),
        None,
        "the summary request changes nothing"
    );
    assert_eq!(
        event("session.execution.started", None, None),
        Some(AgentHook::PromptSubmitted)
    );
    assert_eq!(event("tool.execute.before", Some("shell"), None), None);
    assert_eq!(
        event("tool.execute.after", Some("shell"), None),
        Some(AgentHook::UsedTool(Some("shell".into())))
    );
    assert_eq!(
        event("session.execution.succeeded", None, None),
        Some(AgentHook::Stopped)
    );
    assert_eq!(
        event("session.execution.interrupted", None, None),
        Some(AgentHook::Stopped)
    );
    assert_eq!(
        event("session.execution.failed", None, Some("Rate limited")),
        Some(AgentHook::Failed("Rate limited".into()))
    );
    // opencode's names mean nothing from another agent; Claude Code's
    // events mean the same from any.
    assert_eq!(
        hook_events::hook(Some("codex"), "session.execution.succeeded", None, None),
        None
    );
    assert_eq!(
        hook_events::hook(Some("gemini"), "Stop", None, None),
        Some(AgentHook::Stopped)
    );

    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    let turn = [
        ("start", None),
        ("session.execution.started", None),
        ("permission.asked", Some("shell")),
        ("permission.replied", None),
        ("tool.execute.after", Some("shell")),
        ("form.created", None),
    ];
    let mut states = Vec::new();
    for (offset, (name, tool)) in turn.into_iter().enumerate() {
        hook(
            &mut machine,
            event(name, tool, None).unwrap(),
            c.at(offset as f64),
        );
        states.push(machine.state());
    }
    use AgentState::*;
    assert_eq!(
        states,
        [Idle, Working, NeedsInput, Working, Working, NeedsInput]
    );
    hook(
        &mut machine,
        event("form.cancelled", None, None).unwrap(),
        c.at(10.0),
    );
    assert_eq!(machine.state(), Working);
    hook(
        &mut machine,
        event("session.execution.succeeded", None, None).unwrap(),
        c.at(11.0),
    );
    assert_eq!(machine.state(), Done);
    // An edit's permission is answered by its reply, not by the tool
    // (opencode asks for "edit" whichever tool writes).
    hook(
        &mut machine,
        event("session.execution.started", None, None).unwrap(),
        c.at(12.0),
    );
    hook(
        &mut machine,
        event("permission.asked", Some("edit"), None).unwrap(),
        c.at(13.0),
    );
    hook(
        &mut machine,
        event("tool.execute.after", Some("write"), None).unwrap(),
        c.at(14.0),
    );
    assert_eq!(machine.state(), NeedsInput);
    hook(
        &mut machine,
        event("permission.replied", None, None).unwrap(),
        c.at(15.0),
    );
    assert_eq!(machine.state(), Working);
}

#[test]
fn a_tool_running_answers_its_own_approval() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(
        &mut machine,
        notification("Claude needs your permission to use Bash"),
        c.at(3.0),
    );
    assert_eq!(machine.state(), AgentState::NeedsInput);
    // A parallel subagent's edit doesn't answer it.
    assert!(!hook(
        &mut machine,
        AgentHook::UsedTool(Some("Edit".into())),
        c.at(4.0)
    ));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    // Approved with a number key, no Return: the command runs, and says
    // so.
    machine.handle(AgentEvent::Keystroke, c.at(5.0));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    hook(
        &mut machine,
        AgentHook::UsedTool(Some("Bash".into())),
        c.at(6.0),
    );
    assert_eq!(machine.state(), AgentState::Working);
    // A tool the hook doesn't name answers any approval.
    hook(
        &mut machine,
        notification("Claude needs your permission to use Write"),
        c.at(7.0),
    );
    hook(&mut machine, AgentHook::UsedTool(None), c.at(8.0));
    assert_eq!(machine.state(), AgentState::Working);

    assert_eq!(
        requested_tool("Claude needs your permission to use Bash").as_deref(),
        Some("Bash")
    );
    assert_eq!(
        requested_tool("Allow mcp__docs__read? It wants to use mcp__docs__read.").as_deref(),
        Some("mcp__docs__read")
    );
    assert_eq!(requested_tool("Claude needs your input"), None);
}

#[test]
fn tools_after_the_turn_change_nothing() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(&mut machine, AgentHook::Stopped, c.at(10.0));
    // A background task's tool finishing after Stop.
    assert!(!hook(
        &mut machine,
        AgentHook::UsedTool(Some("Bash".into())),
        c.at(12.0)
    ));
    assert_eq!(machine.state(), AgentState::Done, "still unseen");
    machine.handle(AgentEvent::Acknowledged, c.at(13.0));
    assert!(!hook(
        &mut machine,
        AgentHook::UsedTool(Some("Bash".into())),
        c.at(14.0)
    ));
    assert_eq!(machine.state(), AgentState::Idle);
    assert_eq!(machine.next_deadline(), None);
}

#[test]
fn a_dismissed_question_ends_after_a_while() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(
        &mut machine,
        notification("Claude needs your permission to use Bash"),
        c.at(2.0),
    );
    // Esc on the prompt sends nothing; someone away is still asked for a
    // good while.
    assert!(!machine.tick(c.at(600.0)));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert_eq!(machine.next_deadline(), Some(c.at(1802.0)));
    assert!(machine.tick(c.at(1900.0)));
    assert_eq!(machine.state(), AgentState::Idle);
}

#[test]
fn impulse_status_reports_are_kept() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(
        &mut machine,
        AgentHook::Status(AgentState::Working),
        c.at(1.0),
    );
    assert_eq!(machine.state(), AgentState::Working);
    assert_eq!(
        machine.next_deadline(),
        None,
        "a silent wrapper keeps working"
    );
    assert!(!machine.tick(c.at(5000.0)));
    hook(
        &mut machine,
        AgentHook::Status(AgentState::NeedsInput),
        c.at(5001.0),
    );
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert_eq!(machine.next_deadline(), None);
    hook(
        &mut machine,
        AgentHook::Status(AgentState::Done),
        c.at(5002.0),
    );
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn idle_reminders_dont_finish_a_turn() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(&mut machine, AgentHook::Stopped, c.at(10.0));
    machine.handle(AgentEvent::Acknowledged, c.at(11.0));
    assert_eq!(machine.state(), AgentState::Idle);
    // Claude Code's reminder a minute after the turn.
    assert!(!hook(
        &mut machine,
        notification("Claude is waiting for your input"),
        c.at(71.0)
    ));
    assert_eq!(machine.state(), AgentState::Idle);
    // Mid-turn, a notification that asks nothing still ends the turn.
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(80.0));
    hook(
        &mut machine,
        notification("Claude is waiting for your input"),
        c.at(90.0),
    );
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn a_long_silence_ends_an_interrupted_hook_turn() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    stream(&mut machine, &c, 1.0, 20.0);
    // Esc mid-turn: no Stop comes, and the spinner stops.
    assert!(!machine.tick(c.at(200.0)));
    assert!(machine.tick(c.at(330.0)));
    assert_eq!(
        machine.state(),
        AgentState::Idle,
        "interrupted, not finished: nothing to flag"
    );

    // Silence from before the turn started doesn't count.
    let mut quiet = AgentStateMachine::new(c.at(0.0));
    stream(&mut quiet, &c, 0.0, 1.0);
    hook(&mut quiet, AgentHook::PromptSubmitted, c.at(600.0));
    assert!(!quiet.tick(c.at(601.0)));
    assert_eq!(quiet.next_deadline(), Some(c.at(900.0)));
}

#[test]
fn an_interrupted_hook_ends_the_turn_at_idle() {
    // Pi's extension says so at once, where Claude Code falls silent.
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    assert_eq!(machine.state(), AgentState::Working);
    hook(&mut machine, AgentHook::Interrupted, c.at(5.0));
    assert_eq!(
        machine.state(),
        AgentState::Idle,
        "interrupted, not finished: nothing to flag"
    );
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(9.0));
    assert_eq!(machine.state(), AgentState::Working);
}

#[test]
fn a_stopped_spinner_ends_an_interrupted_hook_turn() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    machine.handle(title("◐ Fix the parser"), c.at(1.1));
    machine.handle(title("◑ Fix the parser"), c.at(2.0));
    stream(&mut machine, &c, 2.0, 10.0);
    assert!(
        machine.next_deadline().unwrap() > c.at(300.0),
        "spinning: only a long silence ends it"
    );
    // Esc: the spinner stops and no Stop comes, while the prompt
    // redraws and the user types the next one.
    machine.handle(title("✳ Fix the parser"), c.at(10.0));
    let mut t = 10.5;
    while t < 20.0 {
        machine.handle(AgentEvent::Keystroke, c.at(t));
        machine.handle(AgentEvent::Output, c.at(t + 0.05));
        t += 0.5;
    }
    assert_eq!(machine.next_deadline(), Some(c.at(18.0)));
    assert!(!machine.tick(c.at(17.0)));
    assert!(machine.tick(c.at(18.0)));
    assert_eq!(
        machine.state(),
        AgentState::Idle,
        "interrupted, not finished: nothing to flag"
    );
}

#[test]
fn subagents_in_the_background_keep_it_working() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    machine.handle(title("◐ Fix the parser"), c.at(1.1));
    // The turn ends with subagents running: the spinner stops, the
    // reminder that it waits for input comes, and neither ends it.
    assert!(!hook(&mut machine, AgentHook::AwaitingSubagents, c.at(5.0)));
    assert!(machine.awaiting_subagents());
    machine.handle(title("✳ Fix the parser"), c.at(5.1));
    assert!(!hook(
        &mut machine,
        notification("Claude is waiting for your input"),
        c.at(65.0)
    ));
    assert!(!machine.tick(c.at(100.0)));
    assert_eq!(machine.state(), AgentState::Working);
    // One finishes and the agent takes another turn, then stops for good.
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(120.0));
    assert!(!machine.awaiting_subagents());
    assert!(hook(&mut machine, AgentHook::Stopped, c.at(130.0)));
    assert_eq!(machine.state(), AgentState::Done);
    // Silence still ends a wait nobody reports the end of.
    hook(&mut machine, AgentHook::AwaitingSubagents, c.at(200.0));
    assert_eq!(machine.next_deadline(), Some(c.at(500.0)));
    assert!(machine.tick(c.at(500.0)));
    assert_eq!(machine.state(), AgentState::Idle);
}

#[test]
fn subagent_hook_heartbeats_keep_awaiting_subagents_alive() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    hook(&mut machine, AgentHook::AwaitingSubagents, c.at(10.0));
    assert_eq!(machine.state(), AgentState::Working);
    assert!(machine.awaiting_subagents());
    assert_eq!(machine.next_deadline(), Some(c.at(310.0)));

    // Advance 200 s and receive a subagent hook heartbeat.
    assert!(!machine.tick(c.at(210.0)));
    machine.touch_hook(c.at(210.0));
    assert_eq!(machine.state(), AgentState::Working);
    assert!(machine.awaiting_subagents());
    assert_eq!(machine.next_deadline(), Some(c.at(510.0)));

    // Advance another 200 s (400 s since AwaitingSubagents > 300 s silence_with_hooks).
    assert!(!machine.tick(c.at(410.0)));
    assert_eq!(machine.state(), AgentState::Working);
    assert!(machine.awaiting_subagents());

    // Silence for 300 s after the last touch_hook still expires cleanly.
    assert!(!machine.tick(c.at(509.9)));
    assert!(machine.tick(c.at(510.0)));
    assert_eq!(machine.state(), AgentState::Idle);
    assert!(!machine.awaiting_subagents());
}

#[test]
fn a_stopped_spinner_waits_for_the_hooks() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    machine.handle(title("◐ Fix the parser"), c.at(1.1));
    // A permission prompt stops the spinner; Claude Code reports it 6 s
    // later.
    machine.handle(title("✳ Fix the parser"), c.at(10.0));
    assert!(!machine.tick(c.at(16.0)));
    hook(
        &mut machine,
        notification("Claude needs your permission to use WebFetch"),
        c.at(16.2),
    );
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert_eq!(
        machine.next_deadline(),
        Some(c.at(16.2) + Duration::from_secs(1800))
    );
    // Approved: the spinner starts again (WebFetch reports no
    // PostToolUse).
    machine.handle(title("◑ Fix the parser"), c.at(20.0));
    assert_eq!(machine.state(), AgentState::Working);
    // A turn that ends reports Stop around when the spinner stops.
    machine.handle(title("✳ Fix the parser"), c.at(30.0));
    hook(&mut machine, AgentHook::Stopped, c.at(30.2));
    assert_eq!(machine.state(), AgentState::Done);
    assert_eq!(machine.next_deadline(), None);
    // Background tasks spin it after Stop: still done.
    assert!(!machine.handle(title("◐ Fix the parser"), c.at(31.0)));
    assert_eq!(machine.state(), AgentState::Done);
}

#[test]
fn a_spinner_after_a_guessed_end_resumes_the_turn() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    machine.handle(title("◐ Ask about the schema"), c.at(1.1));
    // A question that reports nothing.
    machine.handle(title("✳ Ask about the schema"), c.at(5.0));
    machine.tick(c.at(13.0));
    assert_eq!(machine.state(), AgentState::Idle);
    // Answered: it goes on.
    machine.handle(title("◑ Ask about the schema"), c.at(40.0));
    assert_eq!(machine.state(), AgentState::Working);
    hook(&mut machine, AgentHook::Stopped, c.at(60.0));
    machine.handle(AgentEvent::Acknowledged, c.at(61.0));
    // An idle the hooks reported isn't resumed by a spinner.
    assert!(!machine.handle(title("◐ Ask about the schema"), c.at(62.0)));
    assert_eq!(machine.state(), AgentState::Idle);

    assert!(is_spinner(Some('◒')));
    assert!(!is_spinner(Some('✳')));
}

#[test]
fn exit_is_final() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    machine.handle(AgentEvent::Submit, c.at(1.0));
    assert!(machine.handle(AgentEvent::Exited, c.at(2.0)));
    assert!(!machine.handle(AgentEvent::Submit, c.at(3.0)));
    assert_eq!(machine.state(), AgentState::Exited);
    assert!(AgentState::Done.wants_user() && AgentState::NeedsInput.wants_user());
    assert!(!AgentState::Working.wants_user());
}

#[test]
fn permission_request_and_session_end_hooks_transition_immediately() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    hook(&mut machine, AgentHook::PromptSubmitted, c.at(1.0));
    assert_eq!(machine.requested_tool(), None);

    // Immediate PermissionRequest enters NeedsInput with requested_tool.
    assert!(hook(
        &mut machine,
        AgentHook::PermissionRequested(Some("Bash".into())),
        c.at(2.0)
    ));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert_eq!(machine.requested_tool(), Some("Bash"));

    // A delayed generic Notification 6 s later doesn't erase requested_tool
    // or re-fire a transition.
    assert!(!hook(
        &mut machine,
        notification("Claude needs your input"),
        c.at(8.0)
    ));
    assert_eq!(machine.requested_tool(), Some("Bash"));

    // Another tool finishing (e.g. background subagent) doesn't clear Bash.
    assert!(!hook(
        &mut machine,
        AgentHook::UsedTool(Some("Edit".into())),
        c.at(9.0)
    ));
    assert_eq!(machine.state(), AgentState::NeedsInput);

    // Matching tool clears NeedsInput -> Working and clears requested_tool.
    assert!(hook(
        &mut machine,
        AgentHook::UsedTool(Some("Bash".into())),
        c.at(10.0)
    ));
    assert_eq!(machine.state(), AgentState::Working);
    assert_eq!(machine.requested_tool(), None);

    // SessionEnded transitions straight to Exited.
    assert!(hook(&mut machine, AgentHook::SessionEnded, c.at(12.0)));
    assert_eq!(machine.state(), AgentState::Exited);

    // A live SessionStarted hook recovers from Exited (e.g. soft session end / resume).
    assert!(hook(&mut machine, AgentHook::SessionStarted, c.at(13.0)));
    assert_eq!(machine.state(), AgentState::Idle);
    assert!(machine.ready_reported());
}

#[test]
fn permission_requested_marks_reported_after_heuristic_needs_input() {
    let c = clock();
    let mut machine = AgentStateMachine::new(c.at(0.0));
    // Heuristic notification enters NeedsInput with reported = false.
    assert!(machine.handle(
        AgentEvent::Notification("Claude needs your permission to use Bash".into()),
        c.at(1.0)
    ));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert!(!machine.reported);

    // Authoritative PermissionRequested hook confirms NeedsInput without
    // changing state and still marks `reported = true`.
    assert!(!hook(
        &mut machine,
        AgentHook::PermissionRequested(Some("Bash".into())),
        c.at(2.0)
    ));
    assert_eq!(machine.state(), AgentState::NeedsInput);
    assert!(machine.reported);
}
