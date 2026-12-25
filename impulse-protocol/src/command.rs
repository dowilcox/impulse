//! What a request asks for, typed: the app's control server matches on
//! [`Command`] instead of reading `command` and `arguments` by hand. The
//! arguments are read as leniently as the Swift app reads them (a number
//! that doesn't parse is absent, an unknown review scope is `uncommitted`,
//! an unknown status is `idle`), and in the same order of precedence (a
//! `tasks` request with `wait` waits, whatever else it says).
//!
//! It's only a view: the request itself stays the wire format, and every
//! argument here is one `impulse` or `impulse mcp` sends.

use crate::agent_tools::Severity;
use crate::control::ControlRequest;
use crate::json;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// `impulse open`/`edit` (`edit` is `request.wait`), and `open_file`.
    Open {
        path: Option<String>,
        line: Option<u32>,
        column: Option<u32>,
        /// An agent's `open_file`: don't take focus from another app.
        background: bool,
    },
    Review {
        scope: ReviewScope,
        background: bool,
    },
    Split {
        down: bool,
        command: Option<String>,
        /// An agent's `open_terminal`: the user's focus stays where it is.
        background: bool,
    },
    Tab {
        command: Option<String>,
        background: bool,
    },
    Notify {
        title: Option<String>,
        message: String,
    },
    Status {
        state: AgentStatus,
        /// Each report replaces the message; `None` clears it.
        message: Option<String>,
    },
    Checkpoint {
        /// `None`: "manual checkpoint".
        message: Option<String>,
    },
    Hook(Box<Hook>),
    Tasks(Tasks),
    Turns {
        limit: Option<usize>,
    },
    Comments(Comments),
    Problems {
        path: Option<String>,
        /// This severity and worse (`--errors` is `Error`).
        minimum: Option<Severity>,
    },
    Blocks(Blocks),
    Unsaved,
    Project,
    Workspaces(Workspaces),
    /// close_terminal: one the caller opened.
    CloseTerminal {
        terminal: String,
    },
    /// What the user has open in the editor (`impulse editor`,
    /// get_editor_context).
    Editor,
    /// `impulse mcp` asking which tools the settings turn off; answered
    /// with `{"disabled": [names]}` as data.
    McpTools,
    /// Anything else: answered "impulse: unknown command '…'".
    Unknown(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewScope {
    LastTurn,
    Uncommitted,
    Staged,
    Unstaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Working,
    /// "waiting": the agent needs the user.
    NeedsInput,
    Done,
    Idle,
}

/// What an agent's hook reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hook {
    pub agent: Option<String>,
    pub event: String,
    pub message: Option<String>,
    pub session: Option<String>,
    /// Tool events: which tool, and the shell command or file it acts on.
    pub tool: Option<String>,
    pub tool_command: Option<String>,
    pub tool_file: Option<String>,
    pub tool_input: Option<String>,
    /// Claude Code `SessionEnd` reason (`clear`, `logout`, `prompt_input_exit`, …).
    pub reason: Option<String>,
    /// The folder the hook says the agent is in.
    pub hook_cwd: Option<String>,
    /// Claude Code: the subagent the event comes from, and its type.
    pub subagent: Option<String>,
    pub subagent_type: Option<String>,
    /// An Agent call: what it asks for, the type it starts, whether the
    /// subagent gets a folder of its own, and (once it returns) its id.
    pub tool_description: Option<String>,
    pub tool_subagent_type: Option<String>,
    pub tool_isolated: bool,
    pub launched: Option<String>,
    /// The Agent call left its subagent running in the background.
    pub launched_async: bool,
    /// A Stop: the subagents still running in the background, as JSON.
    pub background: Option<String>,
    /// A UserPromptSubmit: the subagents whose finishing it reports.
    pub notified: Option<String>,
    /// A Stop: a Stop hook already made the agent carry on (Claude Code).
    pub stop_hook_active: bool,
    /// The inbox (`event` "inbox"): the message the extension delivered.
    pub ack: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tasks {
    /// The repository's workspaces (`impulse tasks`, `list_tasks`).
    List,
    Show(String),
    /// Until the first of `tasks` stops.
    Wait {
        tasks: Vec<Target>,
        /// Seconds; `None` waits as long as it takes.
        timeout: Option<f64>,
    },
    New(NewTask),
    Finish(String),
    Archive(String),
    /// A message for the agent in another workspace (`impulse tasks send`,
    /// send_to_task).
    Send(SendMessage),
    /// The reply to the last message the caller sent a workspace (`impulse
    /// tasks reply`, get_task_reply).
    Reply {
        task: Target,
        /// Wait for it when it hasn't come yet: `Some(None)` as long as it
        /// takes, `Some(Some(seconds))` at most that long.
        wait: Option<Option<f64>>,
    },
    /// Subscribe or unsubscribe the caller pane to a workspace's lifecycle
    /// notes (`impulse tasks subscribe`, subscribe_task).
    Subscribe {
        task: Target,
        events: Vec<String>,
        unsubscribe: bool,
    },
    /// Read or long-poll structured agent lifecycle events (`impulse tasks
    /// events`, poll_agent_events).
    Events {
        cursor: u64,
        tasks: Vec<Target>,
        kinds: Vec<String>,
        wait: bool,
        timeout: Option<f64>,
    },
}

/// Which workspace a request is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A task's folder or branch, or the main checkout's listed name; or
    /// an absolute path to a task's or a main checkout's folder, in any
    /// repository.
    Named(String),
    /// The main checkout (`--main`), whatever it's called.
    MainCheckout,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendMessage {
    pub task: Target,
    pub message: String,
    /// Steer: as soon as the agent's current tool calls finish, rather
    /// than when it's done (`--now`).
    pub now: bool,
    /// Which agent, when the workspace has more than one (its terminal's id).
    pub pane: Option<String>,
    /// Wait for the reply, as `Reply`'s `wait`.
    pub wait: Option<Option<f64>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewTask {
    pub title: String,
    pub base: Option<String>,
    pub agent: Option<String>,
    pub brief: String,
    /// Take the main checkout's uncommitted files along.
    pub move_changes: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Comments {
    List {
        path: Option<String>,
        /// Leave out outdated comments.
        current_only: bool,
    },
    Resolve {
        id: String,
        note: String,
    },
}

/// The window's workspaces (`impulse workspaces`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Workspaces {
    List,
    Open {
        path: String,
        /// Show it now.
        focus: bool,
    },
    /// By folder (absolute) or listed name.
    Close(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocks {
    List,
    Show { id: String, lines: Option<usize> },
}

impl ControlRequest {
    /// `--json`: answer with the JSON as the message.
    pub fn wants_json(&self) -> bool {
        self.arguments.contains_key("json")
    }

    /// An MCP tool call rather than a command typed in a shell.
    pub fn via_mcp(&self) -> bool {
        self.argument("via") == Some("mcp")
    }

    /// The workspace a `tasks` request names: `--main`, or `name`.
    fn target(&self, name: String) -> Target {
        if self.arguments.contains_key("main") {
            Target::MainCheckout
        } else {
            Target::Named(name)
        }
    }

    /// `--wait [--timeout <s>]` on a send or a reply.
    fn reply_wait(&self) -> Option<Option<f64>> {
        self.arguments
            .contains_key("waitReply")
            .then(|| self.argument("timeout").and_then(|t| t.parse().ok()))
    }

    /// What it asks for.
    pub fn parsed(&self) -> Command {
        let arg = |key: &str| self.argument(key).map(String::from);
        let has = |key: &str| self.arguments.contains_key(key);
        let number = |key: &str| self.argument(key).and_then(json::parse_int);
        match self.command.as_str() {
            "open" => Command::Open {
                path: arg("path"),
                line: number("line").and_then(|n| u32::try_from(n).ok()),
                column: number("column").and_then(|n| u32::try_from(n).ok()),
                background: has("background"),
            },
            "review" => Command::Review {
                scope: match self.argument("scope") {
                    Some("last-turn") => ReviewScope::LastTurn,
                    Some("staged") => ReviewScope::Staged,
                    Some("unstaged") => ReviewScope::Unstaged,
                    _ => ReviewScope::Uncommitted,
                },
                background: has("background"),
            },
            "split" => Command::Split {
                down: self.argument("direction") == Some("down"),
                command: arg("command"),
                background: has("background"),
            },
            "tab" => Command::Tab {
                command: arg("command"),
                background: has("background"),
            },
            "notify" => Command::Notify {
                title: arg("title"),
                message: arg("message").unwrap_or_default(),
            },
            "status" => Command::Status {
                state: match self.argument("state") {
                    Some("working") => AgentStatus::Working,
                    Some("waiting") => AgentStatus::NeedsInput,
                    Some("done") => AgentStatus::Done,
                    _ => AgentStatus::Idle,
                },
                message: arg("message").filter(|m| !m.is_empty()),
            },
            "checkpoint" => Command::Checkpoint {
                message: arg("message").filter(|m| !m.is_empty()),
            },
            "hook" => Command::Hook(Box::new(Hook {
                agent: arg("agent"),
                event: arg("event").unwrap_or_default(),
                message: arg("message"),
                session: arg("session"),
                tool: arg("tool"),
                tool_command: arg("toolCommand"),
                tool_file: arg("toolFile"),
                tool_input: arg("toolInput"),
                reason: arg("reason"),
                hook_cwd: arg("hookCwd"),
                subagent: arg("subagent"),
                subagent_type: arg("subagentType"),
                tool_description: arg("toolDescription"),
                tool_subagent_type: arg("toolSubagentType"),
                tool_isolated: has("toolIsolated"),
                launched: arg("launched"),
                launched_async: has("launchedAsync"),
                background: arg("background"),
                notified: arg("notified"),
                stop_hook_active: has("stopHookActive"),
                ack: arg("ack"),
            })),
            "tasks" => Command::Tasks(if let Some(task) = arg("wait") {
                Tasks::Wait {
                    // One name per line, then the main checkout (`--main`).
                    tasks: task
                        .lines()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(|name| Target::Named(name.to_string()))
                        .chain(has("main").then_some(Target::MainCheckout))
                        .collect(),
                    timeout: self.argument("timeout").and_then(|t| t.parse().ok()),
                }
            } else if let Some(task) = arg("send") {
                Tasks::Send(SendMessage {
                    task: self.target(task),
                    message: arg("message").unwrap_or_default(),
                    now: has("now"),
                    pane: arg("pane").filter(|p| !p.is_empty()),
                    wait: self.reply_wait(),
                })
            } else if let Some(task) = arg("reply") {
                Tasks::Reply {
                    task: self.target(task),
                    wait: self.reply_wait(),
                }
            } else if let Some(task) = arg("show") {
                Tasks::Show(task)
            } else if let Some(title) = arg("new") {
                Tasks::New(NewTask {
                    title: title.trim().to_string(),
                    base: arg("base"),
                    agent: arg("agent")
                        .map(|a| a.trim().to_string())
                        .filter(|a| !a.is_empty()),
                    brief: arg("brief").unwrap_or_default(),
                    move_changes: has("move"),
                })
            } else if let Some(task) = arg("finish") {
                Tasks::Finish(task)
            } else if let Some(task) = arg("archive") {
                Tasks::Archive(task)
            } else if let Some(task) = arg("subscribe") {
                Tasks::Subscribe {
                    task: self.target(task),
                    events: arg("events")
                        .map(|raw| {
                            raw.split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default(),
                    unsubscribe: has("unsubscribe"),
                }
            } else if has("events") {
                Tasks::Events {
                    cursor: arg("cursor").and_then(|c| c.parse().ok()).unwrap_or(0),
                    tasks: arg("eventTasks")
                        .unwrap_or_default()
                        .lines()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(|name| Target::Named(name.to_string()))
                        .chain(has("main").then_some(Target::MainCheckout))
                        .collect(),
                    kinds: arg("eventKinds")
                        .map(|raw| {
                            raw.split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default(),
                    wait: has("waitEvents"),
                    timeout: self.argument("timeout").and_then(|t| t.parse().ok()),
                }
            } else {
                Tasks::List
            }),
            "turns" => Command::Turns {
                limit: number("limit").and_then(|n| usize::try_from(n).ok()),
            },
            "comments" => Command::Comments(match arg("resolve") {
                Some(id) => Comments::Resolve {
                    id,
                    note: arg("note").unwrap_or_default().trim().to_string(),
                },
                None => Comments::List {
                    path: arg("path"),
                    current_only: has("current"),
                },
            }),
            "problems" => Command::Problems {
                path: arg("path"),
                minimum: if has("errors") {
                    Some(Severity::Error)
                } else {
                    self.argument("severity").and_then(Severity::from_label)
                },
            },
            "blocks" => Command::Blocks(match arg("show") {
                Some(id) => Blocks::Show {
                    id,
                    lines: number("lines").and_then(|n| usize::try_from(n).ok()),
                },
                None => Blocks::List,
            }),
            "unsaved" => Command::Unsaved,
            "project" => Command::Project,
            "workspaces" => Command::Workspaces(if let Some(path) = arg("open") {
                Workspaces::Open {
                    path,
                    focus: has("focus"),
                }
            } else if let Some(workspace) = arg("close") {
                Workspaces::Close(workspace)
            } else {
                Workspaces::List
            }),
            "close-terminal" => Command::CloseTerminal {
                terminal: arg("terminal").unwrap_or_default(),
            },
            "editor" => Command::Editor,
            "mcp-tools" => Command::McpTools,
            other => Command::Unknown(other.to_string()),
        }
    }
}
