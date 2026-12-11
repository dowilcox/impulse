//! The window's workspaces (`impulse workspaces`, `list_workspaces`), a
//! terminal opened for an agent (`open_terminal`), and what the user has
//! open in the editor (`impulse editor`, `get_editor_context`).

use serde::{Deserialize, Serialize};

use super::comments::code_fence;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceList {
    pub workspaces: Vec<WindowWorkspace>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowWorkspace {
    pub name: String,
    /// Its folder; `None` for Scratch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// "folder", "task" (a worktree of a repository) or "scratch".
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The workspace the caller runs in.
    pub is_caller: bool,
    /// The one the window shows.
    pub is_shown: bool,
    /// Impulse may run the folder's code (language servers, formatters).
    pub trusted: bool,
    pub tabs: usize,
    /// Files open in it with unsaved edits.
    pub unsaved: usize,
    pub agents: Vec<WorkspaceAgent>,
    /// TCP ports its terminals' processes listen on.
    pub ports: Vec<u16>,
    /// An agent opened it (open_workspace) since Impulse started.
    pub opened_by_agent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAgent {
    /// "Claude Code".
    pub name: String,
    /// "working", "needs input", "finished" or "idle".
    pub state: String,
    /// Its terminal's id, as list_command_blocks names it.
    pub terminal: String,
}

impl WindowWorkspace {
    /// One workspace, as `impulse workspaces` lists it.
    pub fn text(&self) -> String {
        let mut what = vec![self.kind.clone()];
        if let Some(branch) = &self.branch {
            what.push(branch.clone());
        }
        let mut marks = Vec::new();
        if self.is_shown {
            marks.push("shown");
        }
        if self.is_caller {
            marks.push("yours");
        }
        if self.opened_by_agent {
            marks.push("opened by an agent");
        }
        let mut line = format!("{} ({})", self.name, what.join(", "));
        if let Some(path) = &self.path {
            line += &format!(" {path}");
        }
        if !marks.is_empty() {
            line += &format!(" [{}]", marks.join(", "));
        }
        let mut details = vec![
            format!("{} tab{}", self.tabs, plural(self.tabs)),
            if self.trusted {
                "trusted"
            } else {
                "restricted"
            }
            .to_string(),
        ];
        if self.unsaved > 0 {
            details.push(format!(
                "{} unsaved file{}",
                self.unsaved,
                plural(self.unsaved)
            ));
        }
        if !self.ports.is_empty() {
            let ports: Vec<String> = self.ports.iter().map(u16::to_string).collect();
            details.push(format!("ports {}", ports.join(", ")));
        }
        line += &format!("\n  {}", details.join(" · "));
        for agent in &self.agents {
            line += &format!(
                "\n  {}: {} (terminal {})",
                agent.name, agent.state, agent.terminal
            );
        }
        line
    }
}

impl WorkspaceList {
    pub fn text(&self) -> String {
        if self.workspaces.is_empty() {
            return "No workspaces are open in this window.".into();
        }
        let count = self.workspaces.len();
        let mut text = format!("{count} workspace{} in this window:", plural(count));
        for workspace in &self.workspaces {
            text += "\n\n";
            text += &workspace.text();
        }
        text
    }
}

/// A terminal opened for an agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedTerminal {
    /// Its id, as list_command_blocks and close_terminal name it.
    pub terminal: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The command waits in its input bar for the user to run it
    /// (`agent_terminal_commands` is `type`).
    pub typed: bool,
}

impl OpenedTerminal {
    pub fn text(&self) -> String {
        let mut text = format!("Opened terminal {} in {}", self.terminal, self.folder);
        match (&self.command, self.typed) {
            (Some(command), true) => {
                text += &format!(
                    ", with `{command}` typed into it for the user to run (Impulse's agent_terminal_commands \
                     setting is type). Tell the user it's waiting for Return."
                );
            }
            (Some(command), false) => text += &format!(", running `{command}`."),
            (None, _) => text += ".",
        }
        text += " Read what it prints with list_command_blocks and get_block_output; close it with close_terminal.";
        text
    }
}

/// The most selected text `get_editor_context` returns, in bytes.
pub const SELECTION_LIMIT: usize = 32 * 1024;

/// What the user has open in the editor in the caller's workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorContext {
    /// The workspace's folder, which the paths are relative to.
    pub workspace: String,
    /// The file the user is looking at, or looked at last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<CurrentEditor>,
    /// Every file open in the workspace's editors.
    pub open: Vec<OpenEditor>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentEditor {
    pub path: String,
    /// The cursor, 1-based.
    pub line: u32,
    pub column: u32,
    pub unsaved: bool,
    /// On screen now, rather than the editor the user last looked at.
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    /// Its first and last lines, 1-based.
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
    /// Cut at [`SELECTION_LIMIT`].
    pub truncated: bool,
}

impl Selection {
    /// `text` cut at [`SELECTION_LIMIT`], on a character boundary.
    pub fn new(text: &str, start_line: u32, end_line: u32) -> Self {
        let mut end = text.len().min(SELECTION_LIMIT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Selection {
            start_line,
            end_line,
            text: text[..end].to_string(),
            truncated: end < text.len(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenEditor {
    pub path: String,
    pub unsaved: bool,
}

impl EditorContext {
    pub fn text(&self) -> String {
        let mut text = String::new();
        match &self.current {
            Some(current) => {
                text += &format!(
                    "{} {}, line {}, column {}",
                    if current.visible {
                        "The user is looking at"
                    } else {
                        "The editor the user looked at last:"
                    },
                    current.path,
                    current.line,
                    current.column
                );
                if current.unsaved {
                    text += " (with unsaved edits)";
                }
                text += ".";
                if let Some(selection) = &current.selection {
                    let lines = if selection.start_line == selection.end_line {
                        format!("line {}", selection.start_line)
                    } else {
                        format!("lines {}–{}", selection.start_line, selection.end_line)
                    };
                    let fence = code_fence(&selection.text);
                    text += &format!(
                        "\n\nSelected, {lines}{}:\n{fence}\n{}\n{fence}",
                        if selection.truncated {
                            " (cut short)"
                        } else {
                            ""
                        },
                        selection.text
                    );
                }
            }
            None => text += "No file is open in the editor in this workspace.",
        }
        if !self.open.is_empty() {
            let files: Vec<String> = self
                .open
                .iter()
                .map(|file| {
                    if file.unsaved {
                        format!("{} (unsaved)", file.path)
                    } else {
                        file.path.clone()
                    }
                })
                .collect();
            text += &format!("\n\nOpen files: {}", files.join(", "));
        }
        text
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}
