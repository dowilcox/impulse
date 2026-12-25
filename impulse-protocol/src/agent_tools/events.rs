//! Structured answers for `subscribe_task` (`impulse tasks subscribe`) and
//! `poll_agent_events` (`impulse tasks events`).

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::json::{self, iso8601, Style};

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTaskAnswer {
    pub task: String,
    pub path: String,
    pub subscribed: bool,
    pub events: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl SubscribeTaskAnswer {
    pub fn json(&self) -> String {
        json::encode(self, Style::PRETTY)
    }

    pub fn text(&self) -> String {
        let mut line = if self.subscribed {
            format!(
                "Subscribed to task {} ({}).",
                self.task,
                self.events.join(", ")
            )
        } else {
            format!("Unsubscribed from task {}.", self.task)
        };
        if let Some(note) = self.note.as_deref().filter(|n| !n.is_empty()) {
            line.push('\n');
            line.push_str(note);
        }
        line
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolledAgentEvent {
    pub cursor: u64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub task: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(with = "iso8601")]
    pub timestamp: SystemTime,
}

impl PolledAgentEvent {
    pub fn compact_json(&self) -> String {
        json::encode(self, Style::COMPACT)
    }

    pub fn line(&self) -> String {
        let mut parts = vec![format!("[#{}] {} {}", self.cursor, self.task, self.kind)];
        if let Some(agent) = self.agent.as_deref().filter(|a| !a.is_empty()) {
            parts.push(format!("({agent})"));
        }
        if let Some(tool) = self.tool.as_deref().filter(|t| !t.is_empty()) {
            parts.push(format!("tool={tool}"));
        }
        if !self.files.is_empty() {
            parts.push(format!("files={}", self.files.join(",")));
        }
        if let Some(detail) = self.detail.as_deref().filter(|d| !d.is_empty()) {
            let one_line = detail.replace('\n', " ");
            parts.push(format!("— {one_line}"));
        }
        parts.join(" ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEventsAnswer {
    pub cursor: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dropped_older: bool,
    pub events: Vec<PolledAgentEvent>,
}

impl AgentEventsAnswer {
    pub fn from_data(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    pub fn json(&self) -> String {
        json::encode(self, Style::PRETTY)
    }

    pub fn text(&self) -> String {
        if self.events.is_empty() {
            return format!("No agent events (cursor {}).", self.cursor);
        }
        let mut lines = Vec::with_capacity(self.events.len() + 2);
        if self.dropped_older {
            lines.push("(older events fell off the 500-event ring buffer)".to_string());
        }
        for event in &self.events {
            lines.push(event.line());
        }
        lines.push(format!("Next cursor: {}", self.cursor));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[test]
    fn subscribe_and_events_answers_round_trip_and_format() {
        let sub = SubscribeTaskAnswer {
            task: "fix-login".into(),
            path: "/repo.worktrees/fix-login".into(),
            subscribed: true,
            events: vec!["turn_end".into(), "needs_input".into()],
            note: None,
        };
        assert_eq!(
            sub.text(),
            "Subscribed to task fix-login (turn_end, needs_input)."
        );
        let decoded: SubscribeTaskAnswer = serde_json::from_str(&sub.json()).unwrap();
        assert_eq!(decoded, sub);

        let answer = AgentEventsAnswer {
            cursor: 7,
            dropped_older: false,
            events: vec![PolledAgentEvent {
                cursor: 7,
                kind: "needs_input".into(),
                repository: Some("/repo".into()),
                task: "fix-login".into(),
                path: "/repo.worktrees/fix-login".into(),
                pane: Some("pane-1".into()),
                agent: Some("Claude Code".into()),
                detail: Some("Waiting for permission".into()),
                tool: Some("Bash".into()),
                files: Vec::new(),
                timestamp: UNIX_EPOCH + Duration::from_secs(60),
            }],
        };
        assert!(answer
            .text()
            .contains("[#7] fix-login needs_input (Claude Code) tool=Bash"));
        let decoded: AgentEventsAnswer = serde_json::from_str(&answer.json()).unwrap();
        assert_eq!(decoded, answer);
    }
}
