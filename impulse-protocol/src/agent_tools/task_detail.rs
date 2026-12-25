//! One task in detail (`impulse tasks show`, `get_task`): what the listing
//! says about it, plus its files, commits, merged state, slot and brief.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::messages::AgentPane;
use super::task_listing::{prefix, TaskListing, Workspace};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDetail {
    pub workspace: Workspace,
    /// Files its branch changes against its base.
    pub changed_files: Vec<String>,
    /// Files with uncommitted changes in its folder.
    pub uncommitted_files: Vec<String>,
    /// Its commits that its base lacks, newest first (at most
    /// [`TaskDetail::COMMIT_LIMIT`]).
    pub commits: Vec<Commit>,
    /// More commits than listed.
    pub more_commits: i64,
    /// Merged into its base (squash merges included); `None` for the main
    /// checkout, or when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<i64>,
    /// Its own port values (`APP_PORT` = 8100), when the project gives
    /// tasks values.
    pub ports: BTreeMap<String, i64>,
    /// What it was started with, when an agent's request made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// The agents running in it, with the terminal ids `impulse tasks send
    /// --pane` takes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentPane>,
    /// The agent's last turn message (persisted across restarts in `last-turn.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    /// How the last turn ended: "finished", "failed", "interrupted" or "exited".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ended: Option<String>,
    /// The last tool reported by the agent's hooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    /// Whether an agent in this workspace is currently waiting for user
    /// input or permission.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_input: bool,
    /// The tool awaiting permission when `needs_input` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_tool: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

impl TaskDetail {
    pub const COMMIT_LIMIT: usize = 50;

    pub fn new(workspace: Workspace) -> Self {
        TaskDetail {
            workspace,
            ..Default::default()
        }
    }

    pub fn text(&self) -> String {
        let listing = TaskListing {
            repository: String::new(),
            workspaces: vec![self.workspace.clone()],
        };
        let mut lines: Vec<String> = listing.text().split('\n').map(String::from).collect();
        // Drop the listing's "repo: 1 workspace" header and blank line.
        lines.drain(..lines.len().min(2));
        for agent in &self.agents {
            let mut line = format!(
                "  {} in terminal {} ({})",
                agent.agent, agent.pane, agent.state
            );
            if agent.needs_input {
                if let Some(tool) = agent.requested_tool.as_deref().filter(|t| !t.is_empty()) {
                    line += &format!(" [asking to use {tool}]");
                }
            }
            lines.push(line);
        }
        if let Some(ended) = self.turn_ended.as_deref().filter(|e| !e.is_empty()) {
            let mut line = format!("  last turn: {ended}");
            if let Some(tool) = self.last_tool.as_deref().filter(|t| !t.is_empty()) {
                line += &format!(" (last tool: {tool})");
            }
            lines.push(line);
        } else if let Some(tool) = self.last_tool.as_deref().filter(|t| !t.is_empty()) {
            lines.push(format!("  last tool: {tool}"));
        }
        if let Some(merged) = self.merged {
            lines.push(
                if merged {
                    "  merged into its base"
                } else {
                    "  not merged into its base yet"
                }
                .to_string(),
            );
        }
        if let Some(slot) = self.slot {
            let mut line = format!("  slot {slot}");
            if !self.ports.is_empty() {
                line += ": ";
                line += &ports_text(&self.ports);
            }
            lines.push(line);
        }
        if !self.commits.is_empty() {
            lines.push(String::new());
            lines.push("Commits ahead of its base:".to_string());
            for commit in &self.commits {
                lines.push(format!("  {} {}", prefix(&commit.id, 7), commit.subject));
            }
            if self.more_commits > 0 {
                lines.push(format!("  …and {} more", self.more_commits));
            }
        }
        if !self.changed_files.is_empty() {
            lines.push(String::new());
            lines.push("Changed against its base:".to_string());
            lines.extend(self.changed_files.iter().map(|file| format!("  {file}")));
        }
        if !self.uncommitted_files.is_empty() {
            lines.push(String::new());
            lines.push("Uncommitted:".to_string());
            lines.extend(
                self.uncommitted_files
                    .iter()
                    .map(|file| format!("  {file}")),
            );
        }
        if let Some(brief) = self.brief.as_deref().filter(|b| !b.is_empty()) {
            lines.push(String::new());
            lines.push("Brief:".to_string());
            lines.extend(brief.split('\n').map(|line| format!("  {line}")));
        }
        if let Some(last) = self.last_message.as_deref().filter(|m| !m.is_empty()) {
            lines.push(String::new());
            lines.push("Last message:".to_string());
            lines.extend(last.split('\n').map(|line| format!("  {line}")));
        }
        lines.join("\n")
    }
}

/// "APP_PORT 8100, DB_PORT 5532", by name.
pub(crate) fn ports_text(ports: &BTreeMap<String, i64>) -> String {
    ports
        .iter()
        .map(|(name, port)| format!("{name} {port}"))
        .collect::<Vec<_>>()
        .join(", ")
}
