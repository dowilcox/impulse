//! What agents' hook events mean to Impulse: Claude Code's hook events,
//! Codex's notify, the events Impulse's opencode plugin and Pi
//! extension send (Pi's, and Oh My Pi's through the same extension, under
//! Claude Code's names where they mean the same), and Antigravity's (`agy`)
//! hooks, which share Claude Code's names but for `PreInvocation`, its call
//! to the model. An event may change the
//! agent's state, and Claude Code, the opencode plugin and the Pi
//! extension also read what Impulse answers (a summary of the other tasks,
//! notes about shared files and dependencies, a question before a risky
//! merge, and for Pi whether to trust the folder).

use super::state_machine::AgentHook;

/// What an event says beyond its name, where its meaning depends on it:
/// Antigravity's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Details<'a> {
    /// Antigravity's `PreInvocation`: which call to the model this is in
    /// the turn (0: the user's prompt; more: after a tool ran).
    pub invocation: Option<u64>,
    /// Antigravity's `Stop` (`NO_TOOL_CALL`, `USER_CANCELED`, `ERROR`,
    /// `MAX_INVOCATIONS`, …) or Claude Code's `SessionEnd` (`clear`,
    /// `logout`, `prompt_input_exit`, …): why the turn or session ended.
    pub termination: Option<&'a str>,
}

/// The state change `event` reports; `None` for events that don't change
/// it (tools starting, subagents, compaction, a session's summary). A Stop
/// with subagents still running in the background is
/// `AgentHook::AwaitingSubagents`, which the caller, knowing that, makes it.
pub fn hook(
    agent: Option<&str>,
    event: &str,
    tool: Option<&str>,
    message: Option<&str>,
) -> Option<AgentHook> {
    hook_with(agent, event, tool, message, Details::default())
}

/// `hook`, with what the event says beyond its name.
pub fn hook_with(
    agent: Option<&str>,
    event: &str,
    tool: Option<&str>,
    message: Option<&str>,
    details: Details,
) -> Option<AgentHook> {
    if agent == Some("agy") {
        return agy_hook(event, tool, message, details);
    }
    let message = || message.unwrap_or("").to_string();
    match event {
        "SessionStart" => return Some(AgentHook::SessionStarted),
        "SessionEnd" => {
            return Some(if matches!(details.termination, Some("clear" | "resume")) {
                AgentHook::SessionStarted
            } else {
                AgentHook::SessionEnded
            });
        }
        "UserPromptSubmit" => return Some(AgentHook::PromptSubmitted),
        "PermissionRequest" => {
            return Some(AgentHook::PermissionRequested(tool.map(String::from)));
        }
        "PostToolUse" => return Some(AgentHook::UsedTool(tool.map(String::from))),
        "Stop" | "agent-turn-complete" => return Some(AgentHook::Stopped),
        "StopFailure" => return Some(AgentHook::Failed(message())),
        "Notification" => return Some(AgentHook::Notification(message())),
        _ => {}
    }
    if let Some(name) = pi_like(agent) {
        return Some(match event {
            // A dialog waits for you mid-turn (titled, when it is), then
            // it's answered. Oh My Pi's: a tool call to approve, or its ask
            // tool's questions.
            "prompt.start" => AgentHook::Notification(match message() {
                title if title.is_empty() => format!("{name} needs your input"),
                title => format!("{name} needs your input: {title}"),
            }),
            "prompt.end" => AgentHook::UsedTool(None),
            // A dialog before Pi's first turn (an extension asking at
            // start-up, which holds the first prompt) was answered.
            "prompt.closed" => AgentHook::Answered,
            // Stopped with Esc: nothing to flag, as when Claude Code is.
            "Interrupted" => AgentHook::Interrupted,
            _ => return None,
        });
    }
    if agent != Some("opencode") {
        return None;
    }
    Some(match event {
        // The plugin loaded in the terminal: opencode started.
        "start" => AgentHook::SessionStarted,
        "session.execution.started" => AgentHook::PromptSubmitted,
        "permission.asked" => AgentHook::Notification(format!(
            "opencode needs your permission to use {}",
            tool.unwrap_or("a tool")
        )),
        // opencode's question tool asks with a form.
        "form.created" => AgentHook::Notification("opencode has a question for you".into()),
        "tool.execute.after" => AgentHook::UsedTool(tool.map(String::from)),
        // Answered (or dismissed): back to work, or to the turn's end.
        "permission.replied" | "form.replied" | "form.cancelled" => AgentHook::UsedTool(None),
        // An interrupted turn ends like any other.
        "session.execution.succeeded" | "session.execution.interrupted" => AgentHook::Stopped,
        "session.execution.failed" => AgentHook::Failed(message()),
        _ => return None,
    })
}

/// Antigravity's events. A turn starts at its first call to the model
/// (`PreInvocation` 0; there's no prompt event) and each later call follows
/// a tool; its Stop says why the turn ended, a Stop for Esc included.
fn agy_hook(
    event: &str,
    tool: Option<&str>,
    message: Option<&str>,
    details: Details,
) -> Option<AgentHook> {
    Some(match event {
        "SessionStart" => AgentHook::ConversationStarted,
        "PreInvocation" if agy_starts_turn(event, details.invocation) => AgentHook::PromptSubmitted,
        "PreInvocation" => AgentHook::UsedTool(None),
        "PostToolUse" => AgentHook::UsedTool(tool.map(String::from)),
        "Stop" => match details.termination.unwrap_or("") {
            "USER_CANCELED" => AgentHook::Interrupted,
            reason if agy_failed(reason) => AgentHook::Failed(
                message
                    .filter(|m| !m.trim().is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| agy_failure(reason)),
            ),
            _ => AgentHook::Stopped,
        },
        _ => return None,
    })
}

/// Whether Antigravity's `event` starts the user's turn: its first call to
/// the model (`invocationNum` 0, or not said).
pub fn agy_starts_turn(event: &str, invocation: Option<u64>) -> bool {
    event == "PreInvocation" && invocation.unwrap_or(0) == 0
}

/// Whether a Stop's `terminationReason` is a failure: an error, or one of
/// the limits that cut a turn short.
fn agy_failed(reason: &str) -> bool {
    reason == "ERROR" || reason.starts_with("MAX_")
}

/// What a failed turn's reason says, for its error when the Stop has none.
fn agy_failure(reason: &str) -> String {
    match reason {
        "ERROR" => "Antigravity stopped with an error".into(),
        "MAX_INVOCATIONS" | "MAX_FORCED_INVOCATIONS" => {
            "Antigravity reached its limit of model calls for one turn".into()
        }
        "MAX_TOKEN_BUDGET_EXCEEDED" => "Antigravity ran out of its token budget".into(),
        other => format!("Antigravity stopped: {other}"),
    }
}

/// The name of an agent Impulse's Pi extension reports for: Pi, or Oh My
/// Pi (`omp`, Pi's fork, which loads the same extension).
fn pi_like(agent: Option<&str>) -> Option<&'static str> {
    match agent {
        Some("pi") => Some("Pi"),
        Some("omp") => Some("Oh My Pi"),
        _ => None,
    }
}

/// What Impulse can answer an event with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The repository's other workspaces, when a session starts.
    SessionSummary,
    /// Whether another workspace changes the file just edited.
    EditedFile,
    /// Dependency files a checkout, merge or pull just changed.
    RanShell,
    /// A question before a command that merges a branch a task is still on.
    BeforeShell,
    /// An edit stopped, once, when it would overwrite a file another agent
    /// in the same checkout changed meanwhile.
    BeforeEdit,
    /// A note when an Agent call starts a subagent in a checkout others
    /// are editing.
    BeforeSubagent,
    /// The same note for the subagent itself, as it starts.
    SubagentStarted,
    /// Whether Pi loads the folder's own extensions and settings: yes in a
    /// folder Impulse trusts, no in one it keeps restricted.
    ProjectTrust,
    /// Antigravity's call to the model: the notes its tool events left
    /// (it can't take one after a tool), added to the conversation now.
    FlushPendingNotes,
}

/// Claude Code's tool that starts a subagent (`Task` in older versions).
pub const CLAUDE_SUBAGENT_TOOLS: [&str; 2] = ["Agent", "Task"];

/// Claude Code's tools that edit files.
pub const CLAUDE_EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// opencode's tools that edit files (the plugin reports each file a patch
/// changes).
pub const OPENCODE_EDIT_TOOLS: [&str; 3] = ["edit", "write", "patch"];

/// opencode's tool that starts a subagent (a child session).
pub const OPENCODE_SUBAGENT_TOOL: &str = "subagent";

/// Pi's tools that edit files (Oh My Pi's too).
pub const PI_EDIT_TOOLS: [&str; 2] = ["edit", "write"];

/// Pi's shell tool (Oh My Pi's too).
pub const PI_SHELL_TOOL: &str = "bash";

/// Antigravity's tools that edit files: `Path` names the file of the first
/// two, `TargetFile` the others'.
pub const AGY_EDIT_TOOLS: [&str; 5] = [
    "edit_file",
    "write_file",
    "replace_file_content",
    "multi_replace_file_content",
    "write_to_file",
];

/// Antigravity's shell tool (`CommandLine`).
pub const AGY_SHELL_TOOL: &str = "run_command";

/// Antigravity's tool that starts a subagent, a conversation of its own
/// (`Role`, `TypeName`, and `Workspace`: "inherit" its agent's checkout,
/// "branch" or "share" one of its own).
pub const AGY_SUBAGENT_TOOL: &str = "invoke_subagent";

/// Whether `agent`'s `tool` starts a subagent.
pub fn starts_subagent(agent: Option<&str>, tool: Option<&str>) -> bool {
    match (agent, tool) {
        (Some("claude"), Some(tool)) => CLAUDE_SUBAGENT_TOOLS.contains(&tool),
        (Some("opencode"), Some(tool)) => tool == OPENCODE_SUBAGENT_TOOL,
        (Some("agy"), Some(tool)) => tool == AGY_SUBAGENT_TOOL,
        _ => false,
    }
}

/// Whether `agent`'s `tool` edits files.
pub fn edits_files(agent: Option<&str>, tool: Option<&str>) -> bool {
    match (agent, tool) {
        (Some("claude"), Some(tool)) => CLAUDE_EDIT_TOOLS.contains(&tool),
        (Some("opencode"), Some(tool)) => OPENCODE_EDIT_TOOLS.contains(&tool),
        (Some("pi" | "omp"), Some(tool)) => PI_EDIT_TOOLS.contains(&tool),
        (Some("agy"), Some(tool)) => AGY_EDIT_TOOLS.contains(&tool),
        _ => false,
    }
}

/// Whether Impulse's answers to `agent` are the simple JSON its plugin or
/// extension reads (`{"context": …}`, `{"ask": …}`, `{"deny": …}`), not
/// Claude Code's hook output.
pub fn reads_plugin_replies(agent: Option<&str>) -> bool {
    matches!(agent, Some("opencode" | "pi" | "omp"))
}

/// The Claude Code hook event an event of `agent`'s stands for, as far as
/// its subagents go: opencode's plugin reports the same moments under
/// opencode's names (a turn's end is its session's execution ending, a
/// subagent's start and stop its child session's). Antigravity's are
/// Claude Code's but for its turn's start, a `PreInvocation` that only
/// `agy_starts_turn` tells from the others: the caller's to name.
pub fn subagent_event<'a>(agent: Option<&str>, event: &'a str) -> &'a str {
    if agent != Some("opencode") {
        return event;
    }
    match event {
        "start" => "SessionStart",
        "session.execution.started" => "UserPromptSubmit",
        "session.execution.succeeded"
        | "session.execution.interrupted"
        | "session.execution.failed" => "Stop",
        "tool.execute.before" => "PreToolUse",
        "tool.execute.after" => "PostToolUse",
        "subagent.start" => "SubagentStart",
        "subagent.stop" => "SubagentStop",
        other => other,
    }
}

/// Which answer `event` may get; `None` for events, and agents, that don't
/// read one.
pub fn reply(agent: Option<&str>, event: &str, tool: Option<&str>) -> Option<Reply> {
    match (agent?, event, tool) {
        ("claude", "SessionStart", _) => Some(Reply::SessionSummary),
        ("claude", "PostToolUse", Some(tool)) if CLAUDE_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::EditedFile)
        }
        ("claude", "PostToolUse", Some("Bash")) => Some(Reply::RanShell),
        ("claude", "PreToolUse", Some("Bash")) => Some(Reply::BeforeShell),
        ("claude", "PreToolUse", Some(tool)) if CLAUDE_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::BeforeEdit)
        }
        ("claude", "PreToolUse", Some(tool)) if CLAUDE_SUBAGENT_TOOLS.contains(&tool) => {
            Some(Reply::BeforeSubagent)
        }
        ("claude", "SubagentStart", _) => Some(Reply::SubagentStarted),
        ("opencode", "session.start", _) => Some(Reply::SessionSummary),
        ("opencode", "tool.execute.after", Some(tool)) if OPENCODE_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::EditedFile)
        }
        ("opencode", "tool.execute.after", Some("shell")) => Some(Reply::RanShell),
        ("opencode", "tool.execute.before", Some("shell")) => Some(Reply::BeforeShell),
        ("opencode", "tool.execute.before", Some(OPENCODE_SUBAGENT_TOOL)) => {
            Some(Reply::BeforeSubagent)
        }
        ("opencode", "tool.execute.before", Some(tool)) if OPENCODE_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::BeforeEdit)
        }
        ("opencode", "subagent.start", _) => Some(Reply::SubagentStarted),
        ("pi", "SessionStart", _) => Some(Reply::SessionSummary),
        ("pi", "ProjectTrust", _) => Some(Reply::ProjectTrust),
        ("pi", "PostToolUse", Some(tool)) if PI_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::EditedFile)
        }
        ("pi", "PostToolUse", Some(PI_SHELL_TOOL)) => Some(Reply::RanShell),
        ("pi", "PreToolUse", Some(PI_SHELL_TOOL)) => Some(Reply::BeforeShell),
        // Oh My Pi: Pi's, without the folder's trust (it has no such
        // hook), and with subagents (its task tool's, which load the
        // extension too and report as subagents of the pane's agent).
        ("omp", "SessionStart", _) => Some(Reply::SessionSummary),
        ("omp", "PostToolUse", Some(tool)) if PI_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::EditedFile)
        }
        ("omp", "PostToolUse", Some(PI_SHELL_TOOL)) => Some(Reply::RanShell),
        ("omp", "PreToolUse", Some(PI_SHELL_TOOL)) => Some(Reply::BeforeShell),
        ("omp", "PreToolUse", Some(tool)) if PI_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::BeforeEdit)
        }
        ("omp", "SubagentStart", _) => Some(Reply::SubagentStarted),
        // Antigravity: a SessionStart or PreInvocation adds text to the
        // conversation, a PreToolUse asks or denies, and a PostToolUse can
        // only leave its note for the next PreInvocation.
        ("agy", "SessionStart", _) => Some(Reply::SessionSummary),
        ("agy", "PreInvocation", _) => Some(Reply::FlushPendingNotes),
        ("agy", "PostToolUse", Some(tool)) if AGY_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::EditedFile)
        }
        ("agy", "PostToolUse", Some(AGY_SHELL_TOOL)) => Some(Reply::RanShell),
        ("agy", "PreToolUse", Some(AGY_SHELL_TOOL)) => Some(Reply::BeforeShell),
        ("agy", "PreToolUse", Some(tool)) if AGY_EDIT_TOOLS.contains(&tool) => {
            Some(Reply::BeforeEdit)
        }
        ("agy", "PreToolUse", Some(AGY_SUBAGENT_TOOL)) => Some(Reply::BeforeSubagent),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_events_stand_for_claude_codes() {
        let opencode = |event| subagent_event(Some("opencode"), event);
        assert_eq!(opencode("session.execution.succeeded"), "Stop");
        assert_eq!(opencode("tool.execute.before"), "PreToolUse");
        assert_eq!(opencode("subagent.stop"), "SubagentStop");
        assert_eq!(opencode("permission.asked"), "permission.asked");
        // Claude Code's are its own.
        assert_eq!(subagent_event(Some("claude"), "Stop"), "Stop");
        assert_eq!(
            subagent_event(Some("claude"), "subagent.stop"),
            "subagent.stop"
        );
        assert!(starts_subagent(Some("opencode"), Some("subagent")));
        assert!(!starts_subagent(Some("opencode"), Some("Agent")));
        assert!(starts_subagent(Some("claude"), Some("Task")));
        assert!(edits_files(Some("opencode"), Some("patch")));
        assert!(!edits_files(Some("claude"), Some("patch")));
        assert!(!edits_files(Some("codex"), Some("Edit")));
    }

    #[test]
    fn only_claude_code_and_opencode_get_answers() {
        assert_eq!(
            reply(Some("claude"), "SessionStart", None),
            Some(Reply::SessionSummary)
        );
        assert_eq!(
            reply(Some("claude"), "PostToolUse", Some("MultiEdit")),
            Some(Reply::EditedFile)
        );
        assert_eq!(
            reply(Some("claude"), "PreToolUse", Some("Bash")),
            Some(Reply::BeforeShell)
        );
        assert_eq!(
            reply(Some("claude"), "PreToolUse", Some("Write")),
            Some(Reply::BeforeEdit)
        );
        assert_eq!(reply(Some("claude"), "PostToolUse", Some("Read")), None);
        assert_eq!(
            reply(Some("claude"), "PreToolUse", Some("Agent")),
            Some(Reply::BeforeSubagent)
        );
        assert_eq!(
            reply(Some("claude"), "SubagentStart", None),
            Some(Reply::SubagentStarted)
        );
        assert_eq!(reply(Some("claude"), "PostToolUse", Some("Agent")), None);
        assert_eq!(hook(Some("claude"), "SubagentStop", None, None), None);
        assert_eq!(
            reply(Some("opencode"), "session.start", None),
            Some(Reply::SessionSummary)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.after", Some("patch")),
            Some(Reply::EditedFile)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.after", Some("shell")),
            Some(Reply::RanShell)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.before", Some("shell")),
            Some(Reply::BeforeShell)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.before", Some("edit")),
            Some(Reply::BeforeEdit)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.before", Some("subagent")),
            Some(Reply::BeforeSubagent)
        );
        assert_eq!(
            reply(Some("opencode"), "subagent.start", None),
            Some(Reply::SubagentStarted)
        );
        assert_eq!(
            reply(Some("opencode"), "tool.execute.before", Some("read")),
            None
        );
        assert_eq!(reply(Some("opencode"), "PreToolUse", Some("Bash")), None);
        assert_eq!(reply(Some("codex"), "agent-turn-complete", None), None);
        assert_eq!(reply(None, "SessionStart", None), None);
    }

    #[test]
    fn pi_events_are_claude_codes_where_they_mean_the_same() {
        let pi = |event, tool| hook(Some("pi"), event, tool, None);
        assert_eq!(pi("SessionStart", None), Some(AgentHook::SessionStarted));
        assert_eq!(
            pi("UserPromptSubmit", None),
            Some(AgentHook::PromptSubmitted)
        );
        assert_eq!(pi("Stop", None), Some(AgentHook::Stopped));
        assert_eq!(pi("Interrupted", None), Some(AgentHook::Interrupted));
        assert_eq!(hook(Some("claude"), "Interrupted", None, None), None);
        assert_eq!(
            hook(Some("pi"), "StopFailure", None, Some("429 rate limited")),
            Some(AgentHook::Failed("429 rate limited".into()))
        );
        assert_eq!(
            hook(
                Some("pi"),
                "prompt.start",
                None,
                Some("Impulse asks before this merge")
            ),
            Some(AgentHook::Notification(
                "Pi needs your input: Impulse asks before this merge".into()
            ))
        );
        assert_eq!(
            pi("prompt.start", None),
            Some(AgentHook::Notification("Pi needs your input".into()))
        );
        assert_eq!(pi("prompt.end", None), Some(AgentHook::UsedTool(None)));
        assert_eq!(pi("prompt.closed", None), Some(AgentHook::Answered));
        assert_eq!(pi("ProjectTrust", None), None);
        // opencode's names mean nothing from Pi.
        assert_eq!(pi("session.execution.started", None), None);
        assert_eq!(hook(Some("claude"), "prompt.start", None, None), None);
        assert!(edits_files(Some("pi"), Some("write")));
        assert!(!edits_files(Some("pi"), Some("bash")));
        assert!(!starts_subagent(Some("pi"), Some("subagent")));
        assert!(reads_plugin_replies(Some("pi")));
        assert!(reads_plugin_replies(Some("opencode")));
        assert!(!reads_plugin_replies(Some("claude")));
    }

    #[test]
    fn pi_gets_answers_for_its_extensions_events() {
        let pi = |event, tool| reply(Some("pi"), event, tool);
        assert_eq!(pi("SessionStart", None), Some(Reply::SessionSummary));
        assert_eq!(pi("ProjectTrust", None), Some(Reply::ProjectTrust));
        assert_eq!(pi("PostToolUse", Some("edit")), Some(Reply::EditedFile));
        assert_eq!(pi("PostToolUse", Some("write")), Some(Reply::EditedFile));
        assert_eq!(pi("PostToolUse", Some("bash")), Some(Reply::RanShell));
        assert_eq!(pi("PreToolUse", Some("bash")), Some(Reply::BeforeShell));
        // No subagents in Pi, so no edit is stopped for one.
        assert_eq!(pi("PreToolUse", Some("edit")), None);
        assert_eq!(pi("PostToolUse", Some("read")), None);
        // Claude Code's tool names aren't Pi's.
        assert_eq!(pi("PreToolUse", Some("Bash")), None);
        assert_eq!(reply(Some("claude"), "ProjectTrust", None), None);
    }

    #[test]
    fn oh_my_pi_is_pi_with_subagents_and_without_the_folders_trust() {
        let omp = |event, tool| hook(Some("omp"), event, tool, None);
        assert_eq!(omp("SessionStart", None), Some(AgentHook::SessionStarted));
        assert_eq!(omp("Interrupted", None), Some(AgentHook::Interrupted));
        assert_eq!(
            hook(Some("omp"), "prompt.start", None, Some("Approve bash?")),
            Some(AgentHook::Notification(
                "Oh My Pi needs your input: Approve bash?".into()
            ))
        );
        assert_eq!(omp("prompt.end", None), Some(AgentHook::UsedTool(None)));
        // Its subagents' starts and stops change nothing for the pane.
        assert_eq!(omp("SubagentStart", None), None);
        assert_eq!(omp("SubagentStop", None), None);
        assert!(edits_files(Some("omp"), Some("edit")));
        assert!(reads_plugin_replies(Some("omp")));
        assert_eq!(subagent_event(Some("omp"), "SubagentStop"), "SubagentStop");

        let omp = |event, tool| reply(Some("omp"), event, tool);
        assert_eq!(omp("SessionStart", None), Some(Reply::SessionSummary));
        assert_eq!(omp("ProjectTrust", None), None);
        assert_eq!(omp("PostToolUse", Some("write")), Some(Reply::EditedFile));
        assert_eq!(omp("PostToolUse", Some("bash")), Some(Reply::RanShell));
        assert_eq!(omp("PreToolUse", Some("bash")), Some(Reply::BeforeShell));
        assert_eq!(omp("PreToolUse", Some("edit")), Some(Reply::BeforeEdit));
        assert_eq!(omp("SubagentStart", None), Some(Reply::SubagentStarted));
        assert_eq!(omp("PostToolUse", Some("eval")), None);
    }

    #[test]
    fn antigravity_turns_start_at_the_first_model_call_and_say_how_they_end() {
        let agy = |event, invocation, termination, message| {
            hook_with(
                Some("agy"),
                event,
                None,
                message,
                Details {
                    invocation,
                    termination,
                },
            )
        };
        assert_eq!(
            agy("SessionStart", None, None, None),
            Some(AgentHook::ConversationStarted)
        );
        assert_eq!(
            agy("PreInvocation", Some(0), None, None),
            Some(AgentHook::PromptSubmitted)
        );
        // Proto3 JSON omits invocationNum when 0: still starts the turn.
        assert_eq!(
            agy("PreInvocation", None, None, None),
            Some(AgentHook::PromptSubmitted)
        );
        assert_eq!(
            agy("PreInvocation", Some(3), None, None),
            Some(AgentHook::UsedTool(None))
        );
        assert_eq!(
            agy("Stop", None, Some("NO_TOOL_CALL"), Some("Done.")),
            Some(AgentHook::Stopped)
        );
        assert_eq!(agy("Stop", None, None, None), Some(AgentHook::Stopped));
        assert_eq!(
            agy("Stop", None, Some("USER_CANCELED"), None),
            Some(AgentHook::Interrupted)
        );
        assert_eq!(
            agy("Stop", None, Some("ERROR"), Some("429: quota exhausted")),
            Some(AgentHook::Failed("429: quota exhausted".into()))
        );
        assert_eq!(
            agy("Stop", None, Some("MAX_TOKEN_BUDGET_EXCEEDED"), None),
            Some(AgentHook::Failed(
                "Antigravity ran out of its token budget".into()
            ))
        );
        assert_eq!(
            agy("Stop", None, Some("MAX_INVOCATIONS"), None),
            Some(AgentHook::Failed(
                "Antigravity reached its limit of model calls for one turn".into()
            ))
        );
        assert_eq!(
            hook(Some("agy"), "PostToolUse", Some("run_command"), None),
            Some(AgentHook::UsedTool(Some("run_command".into())))
        );
        // A tool starting changes nothing; Claude Code's prompt event isn't
        // Antigravity's.
        assert_eq!(
            hook(Some("agy"), "PreToolUse", Some("edit_file"), None),
            None
        );
        assert_eq!(hook(Some("agy"), "UserPromptSubmit", None, None), None);
        // PreInvocation means nothing from other agents.
        assert_eq!(hook(Some("claude"), "PreInvocation", None, None), None);
        assert!(agy_starts_turn("PreInvocation", Some(0)));
        assert!(agy_starts_turn("PreInvocation", None));
        assert!(!agy_starts_turn("PreInvocation", Some(1)));
        assert!(!agy_starts_turn("SessionStart", Some(0)));
    }

    #[test]
    fn antigravity_gets_answers_for_its_tools() {
        let agy = |event, tool| reply(Some("agy"), event, tool);
        assert_eq!(agy("SessionStart", None), Some(Reply::SessionSummary));
        assert_eq!(agy("PreInvocation", None), Some(Reply::FlushPendingNotes));
        for tool in AGY_EDIT_TOOLS {
            assert_eq!(agy("PostToolUse", Some(tool)), Some(Reply::EditedFile));
            assert_eq!(agy("PreToolUse", Some(tool)), Some(Reply::BeforeEdit));
            assert!(edits_files(Some("agy"), Some(tool)));
        }
        assert_eq!(
            agy("PostToolUse", Some("run_command")),
            Some(Reply::RanShell)
        );
        assert_eq!(
            agy("PreToolUse", Some("run_command")),
            Some(Reply::BeforeShell)
        );
        assert_eq!(
            agy("PreToolUse", Some("invoke_subagent")),
            Some(Reply::BeforeSubagent)
        );
        assert_eq!(agy("PostToolUse", Some("invoke_subagent")), None);
        assert_eq!(agy("Stop", None), None);
        assert_eq!(agy("PostToolUse", Some("view_file")), None);
        // Claude Code's tool names aren't Antigravity's.
        assert_eq!(agy("PreToolUse", Some("Bash")), None);
        assert!(starts_subagent(Some("agy"), Some("invoke_subagent")));
        assert!(!starts_subagent(Some("claude"), Some("invoke_subagent")));
        assert!(!edits_files(Some("agy"), Some("Edit")));
        // Its answers are its own JSON, not the plugins'.
        assert!(!reads_plugin_replies(Some("agy")));
        assert_eq!(subagent_event(Some("agy"), "Stop"), "Stop");
        assert_eq!(reply(Some("claude"), "PreInvocation", None), None);
    }

    #[test]
    fn opencode_permissions_name_the_tool() {
        assert_eq!(
            hook(Some("opencode"), "permission.asked", None, None),
            Some(AgentHook::Notification(
                "opencode needs your permission to use a tool".into()
            ))
        );
        assert_eq!(
            hook(None, "Notification", None, None),
            Some(AgentHook::Notification(String::new()))
        );
    }

    #[test]
    fn claude_permission_request_and_session_end_map_cleanly() {
        assert_eq!(
            hook(Some("claude"), "PermissionRequest", Some("Bash"), None),
            Some(AgentHook::PermissionRequested(Some("Bash".into())))
        );
        assert_eq!(
            hook(Some("claude"), "PermissionRequest", None, None),
            Some(AgentHook::PermissionRequested(None))
        );
        assert_eq!(
            hook_with(
                Some("claude"),
                "SessionEnd",
                None,
                None,
                Details {
                    invocation: None,
                    termination: Some("prompt_input_exit"),
                }
            ),
            Some(AgentHook::SessionEnded)
        );
        // `/clear` and `/resume` switch sessions back to idle rather than exiting.
        for reason in ["clear", "resume"] {
            assert_eq!(
                hook_with(
                    Some("claude"),
                    "SessionEnd",
                    None,
                    None,
                    Details {
                        invocation: None,
                        termination: Some(reason),
                    }
                ),
                Some(AgentHook::SessionStarted)
            );
        }
        assert_eq!(
            hook_with(
                Some("claude"),
                "SessionEnd",
                None,
                None,
                Details {
                    invocation: None,
                    termination: Some("logout"),
                }
            ),
            Some(AgentHook::SessionEnded)
        );
    }
}
