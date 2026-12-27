//! Formatting helpers for agent status, subagents, and turn timestamps shown
//! in the unified bottom bar, plus `TerminalView::agent_bar` which renders the
//! agent composer overlay when open.

use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use gpui_kit::{AnyElement, Context, Window};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::subagents::Subagent;

use crate::terminal::view::TerminalView;

/// "Working · 12s", "Finished 3m ago": the bottom bar's agent status.
pub fn status_text(state: AgentState, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let elapsed = if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    };
    match state {
        AgentState::Working => format!("Working · {elapsed}"),
        AgentState::NeedsInput => "Needs your input".into(),
        AgentState::Done => format!("Finished {elapsed} ago"),
        AgentState::Idle => "Idle".into(),
        AgentState::Exited => "Exited".into(),
    }
}

/// "Waiting on 2 subagents · 40s": the bottom bar's status while the agent's
/// turn ended with subagents still running in the background.
pub fn waiting_text(running: usize, elapsed: Duration) -> String {
    let working = status_text(AgentState::Working, elapsed);
    let elapsed = working.trim_start_matches("Working · ");
    match running {
        1 => format!("Waiting on 1 subagent · {elapsed}"),
        n => format!("Waiting on {n} subagents · {elapsed}"),
    }
}

/// The bottom bar's Subagents button: "Subagents · 2 running", or how many
/// finished once none run.
pub fn subagents_label(running: usize, total: usize) -> String {
    if running > 0 {
        format!("Subagents · {running} running")
    } else {
        format!("Subagents · {total} done")
    }
}

/// A subagent in the Subagents menu: "Fix the parser — running, Edit".
pub fn subagent_line(subagent: &Subagent) -> String {
    let state = if subagent.is_running() {
        match &subagent.last_tool {
            Some(tool) => format!("running, {tool}"),
            None => "running".into(),
        }
    } else {
        "finished".into()
    };
    format!("{} — {state}", subagent.label())
}

/// When a turn started: the time today, else the day too (turns restored
/// from an earlier session can be from another day).
pub fn started_label(started: DateTime<Local>, now: DateTime<Local>) -> String {
    let time = started.format("%-I:%M %p").to_string();
    let day = started.date_naive();
    if day == now.date_naive() {
        time
    } else if now.date_naive().pred_opt() == Some(day) {
        format!("Yesterday at {time}")
    } else {
        format!("{} at {time}", started.format("%b %-d, %Y"))
    }
}

/// "Turn 3 · 2:14 PM (running)".
pub fn turn_label(index: usize, started: SystemTime, running: bool) -> String {
    let started = started_label(DateTime::<Local>::from(started), Local::now());
    format!(
        "Turn {} · {started}{}",
        index + 1,
        if running { " (running)" } else { "" }
    )
}

impl TerminalView {
    /// Renders the agent composer above the terminal bottom edge while it is
    /// open; returns `None` otherwise now that agent controls live in the
    /// unified bottom bar.
    pub(crate) fn agent_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(composer) = self.composer_element(window, cx) {
            return Some(composer);
        }
        if std::mem::take(&mut self.agent.composer_focus_pending) {
            // The composer closed: the keyboard goes back to the program.
            cx.defer_in(window, |view, window, cx| view.focus(window, cx));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use std::time::Instant;

    #[test]
    fn statuses_read_like_the_swift_app() {
        let s = Duration::from_secs;
        assert_eq!(status_text(AgentState::Working, s(12)), "Working · 12s");
        assert_eq!(status_text(AgentState::Working, s(185)), "Working · 3m");
        assert_eq!(status_text(AgentState::Done, s(3720)), "Finished 1h 2m ago");
        assert_eq!(
            status_text(AgentState::NeedsInput, s(5)),
            "Needs your input"
        );
        assert_eq!(status_text(AgentState::Idle, s(5)), "Idle");
        assert_eq!(waiting_text(1, s(40)), "Waiting on 1 subagent · 40s");
        assert_eq!(waiting_text(3, s(185)), "Waiting on 3 subagents · 3m");
    }

    #[test]
    fn subagents_read_as_what_they_were_asked() {
        assert_eq!(subagents_label(2, 5), "Subagents · 2 running");
        assert_eq!(subagents_label(0, 5), "Subagents · 5 done");
        let mut list = impulse_kit::agents::subagents::Subagents::default();
        let now = Instant::now();
        list.launching(Some("Fix the parser"), None, false);
        list.started("a", "general-purpose", None, now);
        list.used_tool("a", "Edit");
        list.launching(None, Some("Explore"), false);
        list.started("b", "Explore", None, now);
        list.stopped("b", Some("Found it"), now);
        let lines: Vec<String> = list.all().iter().map(subagent_line).collect();
        assert_eq!(
            lines,
            ["Fix the parser — running, Edit", "Explore — finished"]
        );
    }

    #[test]
    fn turns_say_the_day_when_it_isnt_today() {
        let now = Local.with_ymd_and_hms(2026, 10, 24, 15, 0, 0).unwrap();
        let today = Local.with_ymd_and_hms(2026, 10, 24, 9, 5, 0).unwrap();
        let yesterday = Local.with_ymd_and_hms(2026, 10, 23, 21, 30, 0).unwrap();
        let earlier = Local.with_ymd_and_hms(2026, 10, 3, 14, 14, 0).unwrap();
        assert_eq!(started_label(today, now), "9:05 AM");
        assert_eq!(started_label(yesterday, now), "Yesterday at 9:30 PM");
        assert_eq!(started_label(earlier, now), "Oct 3, 2026 at 2:14 PM");
    }
}
