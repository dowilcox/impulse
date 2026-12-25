//! What `impulse tasks send` and `tasks reply` (send_to_task and
//! get_task_reply) answer: the message's id, where it went, how far it got,
//! and the reply once there is one.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskMessage {
    pub id: String,
    /// The workspace it went to, as `impulse tasks` names it.
    pub task: String,
    pub is_main_checkout: bool,
    /// The agent there, and its terminal's id (`--pane`).
    pub agent: String,
    pub pane: String,
    /// "awaiting approval", "queued", "handed out", "delivered",
    /// "answered", "declined" or "failed".
    pub state: String,
    /// Why it waits, or what happened (and, for a send that didn't wait
    /// for the reply, why).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The agent's reply, or what ended its turn instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// How the turn that answered it ended: "finished", "interrupted" or
    /// "failed".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ended: Option<String>,
}

impl TaskMessage {
    pub fn is_answered(&self) -> bool {
        self.state == "answered"
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "Message {} to {} ({}): {}.",
            self.id, self.task, self.agent, self.state
        )];
        if let Some(note) = self.note.as_deref().filter(|n| !n.is_empty()) {
            lines.push(note.to_string());
        }
        if let Some(reply) = &self.reply {
            lines.push(String::new());
            lines.push("Reply:".to_string());
            lines.push(reply.clone());
        }
        lines.join("\n")
    }
}

/// An agent in a workspace, as `tasks show` lists it: the id `--pane`
/// (send_to_task's `pane`) takes.
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPane {
    pub pane: String,
    pub agent: String,
    /// "working", "needs input", "finished" or "idle".
    pub state: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_input: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ended: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_reads_with_its_reply() {
        let mut message = TaskMessage {
            id: "m3".into(),
            task: "fix-login".into(),
            agent: "Pi".into(),
            pane: "1a2b3c4d".into(),
            state: "queued".into(),
            note: Some("Pi is working; it gets the message after its current tool calls.".into()),
            ..Default::default()
        };
        assert_eq!(
            message.text(),
            "Message m3 to fix-login (Pi): queued.\nPi is working; it gets the message after its current tool calls."
        );
        message.state = "answered".into();
        message.note = None;
        message.reply = Some("Added the comment.".into());
        message.turn_ended = Some("finished".into());
        assert!(message.is_answered());
        assert_eq!(
            message.text(),
            "Message m3 to fix-login (Pi): answered.\n\nReply:\nAdded the comment."
        );
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["turnEnded"], "finished");
        assert_eq!(json["isMainCheckout"], false);
        assert!(json.get("note").is_none());
    }
}
