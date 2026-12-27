//! What Agent Activity and the titlebar's Agents menu list, worked out from
//! plain facts (`Facts`): the rows in order, what each says, and what can be
//! done with it. No view, terminal or window is read here, so the order,
//! the counts and the actions are tested without one.
//!
//! Every thing is listed once. What needs the user comes first; an agent
//! that does isn't repeated in its repository. Subagents and waits sit
//! under their agent.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use gpui_kit::{EntityId, SharedString};
use impulse_kit::agents::counts::{agent_need, needs_you_label, AgentCounts, AgentNeed};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::listening_ports::ListeningPort;

use super::model::{
    format_app_uptime, format_elapsed, format_finished_subagent_duration,
    format_running_subagent_duration, format_state_duration, order_repo_topology, MessageEntry,
    TopologyNode,
};
use crate::agents::messages::{
    compact_preview, markdown_preview, ActivityWait, MessageDeliveryStatus,
};
use crate::agents::requests::{FinishReadyItem, PendingRequestSummary, RequestKind};

/// A group of rows with a heading that collapses it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SectionKey {
    NeedsYou,
    /// A repository, by its common git directory (or folder).
    Repository(String),
    Messages,
}

/// What a row stands for, whatever its place in the list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowKey {
    Section(SectionKey),
    Request(u64),
    /// A Finish Task tab waiting for the user, by its view.
    Finish(EntityId),
    /// An agent, by its terminal.
    Agent(EntityId),
    /// A running App Runner dev server, by `(workspace_id, port)`.
    AppRunner(u64, u16),
    Subagent(EntityId, String),
    /// "3 finished subagents" of an agent.
    Finished(EntityId),
    Wait(u64),
    Message(String),
}

impl RowKey {
    pub(crate) fn element_id(&self, prefix: &str) -> SharedString {
        let id = match self {
            Self::Section(SectionKey::NeedsYou) => "needs-you".into(),
            Self::Section(SectionKey::Repository(key)) => format!("repository-{key}"),
            Self::Section(SectionKey::Messages) => "messages".into(),
            Self::Request(id) => format!("request-{id}"),
            Self::Finish(id) => format!("finish-{}", id.as_u64()),
            Self::Agent(id) => format!("agent-{}", id.as_u64()),
            Self::AppRunner(ws, port) => format!("app-{ws}-{port}"),
            Self::Subagent(id, sub) => format!("subagent-{}-{sub}", id.as_u64()),
            Self::Finished(id) => format!("finished-{}", id.as_u64()),
            Self::Wait(id) => format!("wait-{id}"),
            Self::Message(key) => format!("message-{key}"),
        };
        format!("{prefix}-{id}").into()
    }

    /// Whether it can be shown beside the list.
    pub(crate) fn has_detail(&self) -> bool {
        !matches!(self, Self::Section(_))
    }
}

/// Which repositories the list covers. What needs the user is always
/// listed, wherever it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepoScope {
    #[default]
    All,
    Current,
}

/// The menu leaves the messages out and is drawn as tall as its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Full,
    Menu,
}

/// What the user did to the list. The same for the menu and the full view,
/// except where each is scrolled to.
#[derive(Clone, Default)]
pub(crate) struct ListUi {
    pub scope: RepoScope,
    /// Optional workspace quick-filter (`None` = All workspaces).
    pub workspace_filter: Option<u64>,
    pub collapsed: HashSet<SectionKey>,
    /// The agents whose finished subagents are listed.
    pub finished_shown: HashSet<EntityId>,
    /// Cleared messages and those of archived tasks are listed too.
    pub show_hidden: bool,
    pub selected: Option<RowKey>,
}

/// A workspace offered as a quick-filter pill in the Activity header bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceFilterOption {
    pub id: u64,
    pub name: String,
}

/// A live listening dev server / App Runner entry in a workspace.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppRunnerEntry {
    pub workspace_id: u64,
    pub workspace_name: String,
    pub canonical_root: String,
    pub repo_key: String,
    pub repo_name: String,
    pub is_task: bool,
    pub requested_from: Option<String>,
    pub port: u16,
    pub pid: i32,
    pub process: String,
    pub has_agent: bool,
    pub started: Instant,
}

impl AppRunnerEntry {
    /// `<process> :<port>` when the process name is informative, else `Dev server :<port>`.
    pub(crate) fn title(&self) -> String {
        let clean = shown_text(self.process.trim(), 40);
        let informative = !clean.is_empty()
            && !matches!(
                clean.to_ascii_lowercase().as_str(),
                "sh" | "bash" | "zsh" | "fish" | "mainthread" | "tokio-runtime-w" | "worker"
            );
        if informative {
            format!("{clean} :{}", self.port)
        } else {
            format!("Dev server :{}", self.port)
        }
    }

    /// `App Runner · started by <workspace> agent` when the workspace has an agent,
    /// else `App Runner · <workspace>`.
    pub(crate) fn subtitle(&self) -> String {
        if self.has_agent {
            format!("App Runner · started by {} agent", self.workspace_name)
        } else {
            format!("App Runner · {}", self.workspace_name)
        }
    }

    pub(crate) fn url(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    pub(crate) fn uptime(&self, now: Instant) -> String {
        format_app_uptime(elapsed(now, self.started))
    }
}

/// An agent running in a terminal of the window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgentEntry {
    pub terminal: EntityId,
    pub pane: String,
    pub agent_name: String,
    pub state: AgentState,
    pub since: Instant,
    /// Whose message waits behind the user's draft in its prompt.
    pub held_from: Option<String>,
    /// What it asks permission for (`AgentTracker::last_permission_detail`)
    /// and with which tool.
    pub asks: Option<String>,
    pub requested_tool: Option<String>,
    pub status_message: Option<String>,
    pub last_tool: Option<String>,
    /// Whole, as the turn ended with it.
    pub last_message: Option<SharedString>,
    /// The last turn ended "failed" or "interrupted".
    pub turn_ended: Option<&'static str>,
    pub turn_count: usize,
    pub workspace: WorkspaceEntry,
}

/// The workspace an agent works in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorkspaceEntry {
    pub id: u64,
    pub name: String,
    pub root: PathBuf,
    pub canonical_root: String,
    pub trusted: bool,
    pub branch: String,
    pub repo_key: String,
    pub repo_name: String,
    pub is_task: bool,
    /// The folder of the agent that asked for the task.
    pub requested_from: Option<String>,
    pub brief: Option<String>,
    pub diff_stat: Option<(usize, usize)>,
    /// Files also changed elsewhere, and where.
    pub overlaps: usize,
    pub overlaps_with: String,
    pub ports: String,
    pub listening_ports: Vec<ListeningPort>,
    pub errors: usize,
}

impl AgentEntry {
    pub(crate) fn need(&self) -> Option<AgentNeed> {
        agent_need(self.state, self.held_from.is_some())
    }

    /// Whether this blocked agent is specifically waiting on a tool/command permission.
    pub(crate) fn is_permission_request(&self) -> bool {
        self.need() == Some(AgentNeed::Blocked)
            && (self.requested_tool.is_some() || self.asks.is_some())
    }

    /// What it's asking, as its hooks said: `Bash: cargo test`.
    pub(crate) fn question(&self) -> Option<String> {
        let asks = self
            .asks
            .as_deref()
            .map(|a| shown_text(a, 200))
            .filter(|a| !a.is_empty());
        let tool = self
            .requested_tool
            .as_deref()
            .map(|t| shown_text(t, 200))
            .filter(|t| !t.is_empty());
        let status = || {
            self.status_message
                .as_deref()
                .map(|m| shown_text(m, 200))
                .filter(|m| !m.is_empty())
        };
        match (tool, asks) {
            (Some(tool), Some(asks)) if !asks.starts_with(tool.as_str()) => {
                Some(format!("{tool}: {asks}"))
            }
            (_, Some(asks)) => Some(asks),
            (Some(tool), None) => Some(status().unwrap_or_else(|| format!("Asks to use {tool}"))),
            (None, None) => status(),
        }
    }

    /// What it's doing or asking: the row's first line.
    pub(crate) fn headline(&self) -> String {
        match self.need() {
            Some(AgentNeed::Blocked) => {
                return self
                    .question()
                    .unwrap_or_else(|| "Waits for an answer in its terminal".into())
            }
            Some(AgentNeed::HeldMessages) => {
                let from = self
                    .held_from
                    .as_deref()
                    .map(|f| shown_text(f, 200))
                    .filter(|f| !f.is_empty())
                    .unwrap_or_else(|| "another agent".into());
                return format!("A message from {from} waits behind your draft");
            }
            None => {}
        }
        let status = self
            .status_message
            .as_deref()
            .map(|m| shown_text(m, 200))
            .filter(|m| !m.is_empty());
        // A failed turn's is often the error, which isn't Markdown.
        let failed = self.turn_ended == Some("failed");
        let said = self
            .last_message
            .as_deref()
            .map(|m| match failed {
                true => shown_text(m, 200),
                false => markdown_preview(m, 200),
            })
            .filter(|m| !m.is_empty());
        match self.state {
            AgentState::Working => status
                .or_else(|| {
                    self.last_tool
                        .as_deref()
                        .map(|tool| shown_text(tool, 200))
                        .filter(|tool| !tool.is_empty())
                        .map(|tool| format!("Using {tool}"))
                })
                .unwrap_or_else(|| "Working".into()),
            _ => match self.turn_ended {
                Some(ended @ ("failed" | "interrupted")) => {
                    let how = if ended == "failed" {
                        "Failed"
                    } else {
                        "Interrupted"
                    };
                    match said.or(status) {
                        Some(text) => format!("{how}: {text}"),
                        None => how.into(),
                    }
                }
                _ => said
                    .or(status)
                    .unwrap_or_else(|| crate::agents::views::state_label(self.state).into()),
            },
        }
    }

    /// `Codex · fix-elevation`: the row's second line.
    pub(crate) fn place(&self) -> String {
        format!("{} · {}", self.agent_name, self.workspace.name)
    }
}

/// A subagent of an agent in the window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SubagentEntry {
    pub parent: EntityId,
    pub id: String,
    pub parent_name: String,
    pub label: String,
    pub role: String,
    pub last_tool: Option<String>,
    pub running: bool,
    pub started: Instant,
    pub finished: Option<Instant>,
    /// Its own worktree, while that's there.
    pub worktree: Option<String>,
    pub edits_shared_checkout: bool,
    pub awaits_report: bool,
    pub result: Option<String>,
}

impl SubagentEntry {
    pub(crate) fn duration(&self, now: Instant) -> String {
        if self.running {
            let elapsed = now.saturating_duration_since(self.started);
            format_running_subagent_duration(elapsed.as_secs())
        } else {
            let end = self.finished.unwrap_or(now);
            format_finished_subagent_duration(end.saturating_duration_since(self.started))
        }
    }

    fn report(&self) -> Option<&str> {
        self.result.as_deref().filter(|r| !r.trim().is_empty())
    }
}

/// A Finish Task tab waiting for the user.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FinishEntry {
    pub view: EntityId,
    pub workspace_id: Option<u64>,
    pub task_name: String,
    pub repository: String,
    pub requester: Option<String>,
    pub one_click_label: Option<&'static str>,
    pub detail: String,
    pub needs_landing_choice: bool,
    pub failed: bool,
}

impl From<FinishReadyItem> for FinishEntry {
    fn from(item: FinishReadyItem) -> Self {
        Self {
            view: item.view.entity_id(),
            workspace_id: None,
            task_name: item.info.task_name,
            repository: item.info.repository,
            requester: item.info.requester,
            one_click_label: item.info.one_click_label,
            detail: item.info.detail,
            needs_landing_choice: item.info.needs_landing_choice,
            failed: item.info.failed,
        }
    }
}

impl FinishEntry {
    pub(crate) fn headline(&self) -> String {
        if self.failed {
            format!("Finishing {} stopped", self.task_name)
        } else if self.needs_landing_choice {
            format!("Choose how to land {}", self.task_name)
        } else {
            format!("{} is ready to finish", self.task_name)
        }
    }

    pub(crate) fn place(&self) -> String {
        match &self.requester {
            Some(requester) => format!("{requester} · {}", self.repository),
            None => self.repository.clone(),
        }
    }
}

/// Everything the lists are made of, for one window.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub requests: Vec<PendingRequestSummary>,
    pub finishes: Vec<FinishEntry>,
    /// In the order of the sidebar.
    pub agents: Vec<AgentEntry>,
    /// Live listening dev servers across open workspaces.
    pub app_runners: Vec<AppRunnerEntry>,
    pub subagents: Vec<SubagentEntry>,
    pub waits: Vec<ActivityWait>,
    /// Newest first, the hidden ones included.
    pub messages: Vec<MessageEntry>,
    pub current_repo: Option<String>,
    pub current_repo_name: Option<String>,
    /// How many repositories have an open workspace.
    pub repositories: usize,
    /// The names of open workspaces by folder, for "from main".
    pub workspace_names: HashMap<String, String>,
    /// Open workspaces in sidebar order, for quick-filter pills.
    pub open_workspaces: Vec<WorkspaceFilterOption>,
    /// Canonical root folder for each open workspace id.
    pub workspace_roots: HashMap<u64, String>,
    /// Which workspace id owns each terminal pane id.
    pub pane_workspaces: HashMap<String, u64>,
}

impl Facts {
    pub(crate) fn counts(&self) -> AgentCounts {
        let mut counts = AgentCounts {
            requests: self.requests.len(),
            finish_ready: self.finishes.len(),
            ..Default::default()
        };
        for agent in &self.agents {
            counts.add_agent(agent.state, agent.held_from.is_some());
        }
        counts
    }

    pub(crate) fn apps_running(&self) -> usize {
        self.app_runners.len()
    }

    /// Resolve the display name of the currently filtered workspace `id`.
    pub(crate) fn workspace_filter_name(&self, id: u64) -> Option<String> {
        self.open_workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.name.clone())
            .or_else(|| {
                self.agents
                    .iter()
                    .find(|a| a.workspace.id == id)
                    .map(|a| a.workspace.name.clone())
            })
            .or_else(|| {
                self.app_runners
                    .iter()
                    .find(|a| a.workspace_id == id)
                    .map(|a| a.workspace_name.clone())
            })
    }

    /// Workspaces that have at least one live agent or App Runner (plus the
    /// currently active workspace filter if it is still open).
    #[cfg(test)]
    pub(crate) fn workspace_filter_options(
        &self,
        active_filter: Option<u64>,
    ) -> Vec<WorkspaceFilterOption> {
        let mut active_ids: HashSet<u64> = HashSet::new();
        for agent in &self.agents {
            if agent.state != AgentState::Exited {
                active_ids.insert(agent.workspace.id);
            }
        }
        for app in &self.app_runners {
            active_ids.insert(app.workspace_id);
        }
        if let Some(id) = active_filter {
            active_ids.insert(id);
        }

        let mut options = Vec::new();
        let mut seen = HashSet::new();
        for ws in &self.open_workspaces {
            if active_ids.contains(&ws.id) && seen.insert(ws.id) {
                options.push(ws.clone());
            }
        }
        for agent in &self.agents {
            if agent.state != AgentState::Exited && seen.insert(agent.workspace.id) {
                options.push(WorkspaceFilterOption {
                    id: agent.workspace.id,
                    name: agent.workspace.name.clone(),
                });
            }
        }
        for app in &self.app_runners {
            if seen.insert(app.workspace_id) {
                options.push(WorkspaceFilterOption {
                    id: app.workspace_id,
                    name: app.workspace_name.clone(),
                });
            }
        }
        options
    }

    pub(crate) fn agent(&self, terminal: EntityId) -> Option<&AgentEntry> {
        self.agents.iter().find(|a| a.terminal == terminal)
    }

    pub(crate) fn app_runner(&self, workspace_id: u64, port: u16) -> Option<&AppRunnerEntry> {
        self.app_runners
            .iter()
            .find(|a| a.workspace_id == workspace_id && a.port == port)
    }

    /// The messages to and from an agent, newest first.
    pub(crate) fn messages_with<'a>(
        &'a self,
        agent: &'a AgentEntry,
    ) -> impl Iterator<Item = &'a MessageEntry> {
        let root = agent.workspace.canonical_root.as_str();
        self.messages.iter().filter(move |m| {
            m.sender_pane == agent.pane
                || m.target_pane == agent.pane
                || m.is_historical
                    && (m.sender_folder.as_deref() == Some(root)
                        || m.target_folder.as_deref() == Some(root))
        })
    }

    /// Messages the lists leave out: cleared, or a task's that's archived.
    pub(crate) fn hidden_messages(&self) -> usize {
        self.messages.iter().filter(|m| m.hidden).count()
    }
}

/// What can be done with a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Act {
    /// Go to a blocked agent's terminal, to answer it there.
    Answer,
    /// Type the held messages into the prompt, after the draft.
    InsertHeld,
    Approve,
    Review,
    Decline,
    /// Land the task in one click.
    Land,
    OpenFinish,
    /// Go to the row's terminal.
    Open,
    /// Open an App Runner's local URL in the browser.
    OpenUrl,
    Message,
    ReviewTurn,
    FinishTask,
    Overlaps,
    Problems,
    OpenWorktree,
    CopyReport,
    CopyMessage,
    /// Go to the other end: who's waited for, or who sent the message.
    OpenOther,
    /// Show or hide what's under a heading or a fold.
    Toggle,
}

/// One of a row's actions: its button, its place in the menu and its key.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RowAction {
    pub act: Act,
    pub label: SharedString,
    /// The key that does it while the row is selected.
    pub key: &'static str,
    pub icon: &'static str,
}

fn action(
    act: Act,
    label: impl Into<SharedString>,
    key: &'static str,
    icon: &'static str,
) -> RowAction {
    RowAction {
        act,
        label: label.into(),
        key,
        icon,
    }
}

/// A row of the list. None knows its position, so rows below a new one
/// stay equal to what they were and keep their place in the list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Row {
    Section {
        key: SectionKey,
        title: SharedString,
        count: usize,
        collapsed: bool,
        /// Finished messages Clear would hide.
        clearable: bool,
        selected: bool,
    },
    Request {
        request: PendingRequestSummary,
        age: SharedString,
        selected: bool,
    },
    Finish {
        finish: FinishEntry,
        selected: bool,
    },
    Agent {
        agent: AgentEntry,
        /// "from main", for a task whose agent isn't above it.
        parent: Option<String>,
        indent: usize,
        age: SharedString,
        selected: bool,
    },
    AppRunner {
        app: AppRunnerEntry,
        indent: usize,
        uptime: SharedString,
        selected: bool,
    },
    Subagent {
        subagent: SubagentEntry,
        indent: usize,
        duration: SharedString,
        selected: bool,
    },
    Finished {
        terminal: EntityId,
        count: usize,
        indent: usize,
        expanded: bool,
        selected: bool,
    },
    Wait {
        wait: ActivityWait,
        /// The waiting agent's terminal, when it's in this window.
        terminal: Option<EntityId>,
        /// Not under its agent's row, so it names the waiting one.
        alone: bool,
        indent: usize,
        selected: bool,
    },
    Message {
        message: MessageEntry,
        age: SharedString,
        selected: bool,
    },
    /// Nothing at all to list.
    Empty,
    /// Room under the last row.
    End,
}

/// The two-line rows' height in `Mode::Menu`, and the headings', one-line
/// rows' and the empty state's. Fixed, so nothing in a row can push another
/// away, the menu knows its height, and a row's place is known before it's
/// drawn.
pub(crate) const ROW_HEIGHT: f32 = 48.;
/// Card height for a Needs You item in `Mode::Menu` (`px(12) py(8)` card + gap).
pub(crate) const NEEDS_YOU_CARD_HEIGHT: f32 = 58.;
/// Card height for a live App Runner entry in `Mode::Menu`.
pub(crate) const APP_RUNNER_ROW_HEIGHT: f32 = 56.;
/// Structured actionable card height in `Mode::Full` (header + metadata + footer).
pub(crate) const FULL_ACTION_CARD_HEIGHT: f32 = 114.;
/// Horizontal card height for active/completed agents in `Mode::Full`.
pub(crate) const FULL_AGENT_CARD_HEIGHT: f32 = 64.;
/// Horizontal card height for live App Runner entries in `Mode::Full`.
pub(crate) const FULL_APP_RUNNER_CARD_HEIGHT: f32 = 64.;
/// A line of what a request asks for in `Mode::Menu`, at most `SUMMARY_LINES` of them.
pub(crate) const SUMMARY_LINE_HEIGHT: f32 = 16.;
/// A line of summary/preview text inside a `Mode::Full` actionable card.
pub(crate) const FULL_SUMMARY_LINE_HEIGHT: f32 = 18.;
/// Vertical gap above summary/preview inside a `Mode::Full` actionable card.
pub(crate) const FULL_SUMMARY_GAP: f32 = 8.;
/// Vertical padding + border of the inset preview box for `SendMessage` in `Mode::Full`.
pub(crate) const FULL_MESSAGE_PREVIEW_CHROME: f32 = 16.;
const SUMMARY_LINES: usize = 3;
/// More than fits even in a wide window, so what's cut off ends in "…".
const SUMMARY_CHARS: usize = 600;
/// What fits on a line of the menu beside the actions.
const SUMMARY_LINE_CHARS: usize = 42;
const SECTION_HEIGHT: f32 = 32.;
pub(crate) const FULL_SECTION_HEIGHT: f32 = 36.;
const LINE_HEIGHT: f32 = 26.;
const EMPTY_HEIGHT: f32 = 132.;
const END_HEIGHT: f32 = 8.;

impl Row {
    pub(crate) fn key(&self) -> Option<RowKey> {
        Some(match self {
            Self::Section { key, .. } => RowKey::Section(key.clone()),
            Self::Request { request, .. } => RowKey::Request(request.id),
            Self::Finish { finish, .. } => RowKey::Finish(finish.view),
            Self::Agent { agent, .. } => RowKey::Agent(agent.terminal),
            Self::AppRunner { app, .. } => RowKey::AppRunner(app.workspace_id, app.port),
            Self::Subagent { subagent, .. } => {
                RowKey::Subagent(subagent.parent, subagent.id.clone())
            }
            Self::Finished { terminal, .. } => RowKey::Finished(*terminal),
            Self::Wait { wait, .. } => RowKey::Wait(wait.wait_id),
            Self::Message { message, .. } => RowKey::Message(message.key.clone()),
            Self::Empty | Self::End => return None,
        })
    }

    pub(crate) fn height_for(&self, mode: Mode) -> f32 {
        match mode {
            Mode::Menu => match self {
                Self::Section { .. } => SECTION_HEIGHT,
                Self::Request { .. } | Self::Finish { .. } => {
                    let lines = self.summary().map_or(0, |s| summary_lines(&s));
                    NEEDS_YOU_CARD_HEIGHT + SUMMARY_LINE_HEIGHT * lines as f32
                }
                Self::Agent { agent, .. } if agent.need().is_some() => NEEDS_YOU_CARD_HEIGHT,
                Self::Agent { .. } | Self::Message { .. } => ROW_HEIGHT,
                Self::AppRunner { .. } => APP_RUNNER_ROW_HEIGHT,
                Self::Subagent { .. } | Self::Finished { .. } | Self::Wait { .. } => LINE_HEIGHT,
                Self::Empty => EMPTY_HEIGHT,
                Self::End => END_HEIGHT,
            },
            Mode::Full => match self {
                Self::Section { .. } => FULL_SECTION_HEIGHT,
                Self::Request { request, .. } => {
                    let lines = self.summary().map_or(0, |s| summary_lines(&s));
                    if lines == 0 {
                        FULL_ACTION_CARD_HEIGHT
                    } else {
                        let box_chrome = if request.kind == RequestKind::SendMessage {
                            FULL_MESSAGE_PREVIEW_CHROME
                        } else {
                            0.
                        };
                        FULL_ACTION_CARD_HEIGHT
                            + FULL_SUMMARY_GAP
                            + box_chrome
                            + FULL_SUMMARY_LINE_HEIGHT * lines as f32
                    }
                }
                Self::Finish { .. } => {
                    let lines = self.summary().map_or(0, |s| summary_lines(&s));
                    if lines == 0 {
                        FULL_ACTION_CARD_HEIGHT
                    } else {
                        FULL_ACTION_CARD_HEIGHT
                            + FULL_SUMMARY_GAP
                            + FULL_SUMMARY_LINE_HEIGHT * lines as f32
                    }
                }
                Self::Agent { agent, .. } if agent.need().is_some() => FULL_ACTION_CARD_HEIGHT,
                Self::Agent { .. } => FULL_AGENT_CARD_HEIGHT,
                Self::AppRunner { .. } => FULL_APP_RUNNER_CARD_HEIGHT,
                Self::Message { .. } => ROW_HEIGHT,
                Self::Subagent { .. } | Self::Finished { .. } | Self::Wait { .. } => LINE_HEIGHT,
                Self::Empty => EMPTY_HEIGHT,
                Self::End => END_HEIGHT,
            },
        }
    }

    /// Inline semantic kind badge for actionable cards in `Mode::Full`.
    pub(crate) fn kind_badge(&self) -> Option<&'static str> {
        match self {
            Self::Request { request, .. } => Some(match request.kind {
                RequestKind::NewTask => "New Task",
                RequestKind::SendMessage => "Send Message",
                RequestKind::ArchiveTask => "Archive Task",
                RequestKind::OpenWorkspace | RequestKind::CloseWorkspace => "Workspace",
            }),
            Self::Finish { .. } => Some("Finish Task"),
            Self::Agent { agent, .. } => match agent.need() {
                Some(AgentNeed::HeldMessages) => Some("Held Message"),
                Some(AgentNeed::Blocked) if agent.is_permission_request() => Some("Permission"),
                Some(AgentNeed::Blocked) => Some("Needs Input"),
                None => None,
            },
            _ => None,
        }
    }

    /// What a request or a Finish asks the user to agree to. It has lines of
    /// its own, before who asks: the main action is beside it.
    pub(crate) fn summary(&self) -> Option<String> {
        let text = match self {
            Self::Request { request, .. } => request.summary.as_deref()?,
            Self::Finish { finish, .. } => &finish.detail,
            _ => return None,
        };
        Some(shown_text(text, SUMMARY_CHARS)).filter(|s| !s.is_empty())
    }

    /// It stops something until the user acts.
    pub(crate) fn needs_you(&self) -> bool {
        match self {
            Self::Request { .. } | Self::Finish { .. } => true,
            Self::Agent { agent, .. } => agent.need().is_some(),
            _ => false,
        }
    }

    /// What can be done with it, the main thing first.
    pub(crate) fn actions(&self) -> Vec<RowAction> {
        match self {
            Self::Section { collapsed, .. } => vec![action(
                Act::Toggle,
                if *collapsed { "Expand" } else { "Collapse" },
                "enter",
                "chevron-down",
            )],
            Self::Request { request, .. } => request_actions(request),
            Self::Finish { finish, .. } => finish_actions(finish),
            Self::Agent { agent, .. } => agent_actions(agent),
            Self::AppRunner { .. } => vec![action(
                Act::OpenUrl,
                "Open in Browser",
                "enter",
                "external-link",
            )],
            Self::Subagent { subagent, .. } => subagent_actions(subagent),
            Self::Finished { expanded, .. } => vec![action(
                Act::Toggle,
                if *expanded { "Collapse" } else { "Expand" },
                "enter",
                "chevron-down",
            )],
            Self::Wait { wait, terminal, .. } => {
                let mut actions = Vec::new();
                if terminal.is_some() {
                    actions.push(action(Act::Open, "Go to Terminal", "enter", "terminal"));
                }
                actions.push(action(
                    Act::OpenOther,
                    format!("Go to {}", wait.target_label),
                    "g",
                    "corner-down-left",
                ));
                actions
            }
            Self::Message { message, .. } => message_actions(message),
            Self::Empty | Self::End => Vec::new(),
        }
    }

    /// The whole row for a screen reader.
    pub(crate) fn spoken(&self) -> String {
        match self {
            Self::Section { title, count, .. } => format!("{title}, {count}"),
            Self::Request { request, age, .. } => {
                let asks = self.summary().map_or(String::new(), |s| format!(": {s}"));
                format!(
                    "{}{asks}, asked by {}, {age}",
                    request.title, request.requester
                )
            }
            Self::Finish { finish, .. } => {
                let asks = self.summary().map_or(String::new(), |s| format!(": {s}"));
                format!("{}{asks}, {}", finish.headline(), finish.place())
            }
            Self::Agent { agent, age, .. } => format!(
                "{}, {}: {}, {age}",
                agent.place(),
                crate::agents::views::state_label(agent.state),
                agent.headline(),
            ),
            Self::AppRunner { app, uptime, .. } => {
                format!("{}, {}, Running · {uptime}", app.title(), app.subtitle())
            }
            Self::Subagent {
                subagent, duration, ..
            } => format!(
                "Subagent {}, {}, {duration}",
                subagent.label,
                if subagent.running {
                    "running"
                } else {
                    "finished"
                }
            ),
            Self::Finished { count, .. } => finished_label(*count),
            Self::Wait { wait, .. } => {
                format!("{} waits for {}", wait.waiter_label, wait.target_label)
            }
            Self::Message { message, age, .. } => format!(
                "Message from {} to {}, {}, {age}: {}",
                message.sender_label,
                message.target_label,
                message.status.label(),
                message.body_preview
            ),
            Self::Empty => EMPTY_TITLE.into(),
            Self::End => String::new(),
        }
    }
}

/// The lines a row keeps for `summary`, by its length, as rows have their
/// height before they're laid out. What needs more is cut with an "…".
pub(crate) fn summary_lines(summary: &str) -> usize {
    summary
        .chars()
        .count()
        .div_ceil(SUMMARY_LINE_CHARS)
        .min(SUMMARY_LINES)
}

/// Another program's text on one line, at most `max` characters of it and
/// then "…", with characters that hide or rearrange text written out.
pub(crate) fn shown_text(text: &str, max: usize) -> String {
    impulse_kit::hidden_text::revealed(&compact_preview(text, max))
}

pub(crate) const EMPTY_TITLE: &str = "No agents running";
pub(crate) const EMPTY_TEXT: &str =
    "Start Claude Code, Codex or another agent in any terminal, or New Task to give one its own branch.";

pub(crate) fn finished_label(count: usize) -> String {
    format!(
        "{count} finished subagent{}",
        if count == 1 { "" } else { "s" }
    )
}

/// Summary line for the Agent Activity header bar:
/// `<N> needs you · <F> finished · <W> working · <A> apps running`,
/// omitting zero counts gracefully.
pub(crate) fn header_summary(counts: &AgentCounts, apps_running: usize) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(needs) = needs_you_label(counts.needs_you()) {
        parts.push(needs);
    }
    if counts.finished > 0 {
        parts.push(format!("{} finished", counts.finished));
    }
    if counts.working > 0 {
        parts.push(format!("{} working", counts.working));
    }
    if apps_running > 0 {
        parts.push(if apps_running == 1 {
            "1 app running".to_string()
        } else {
            format!("{apps_running} apps running")
        });
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(crate) fn request_actions(request: &PendingRequestSummary) -> Vec<RowAction> {
    let mut actions = Vec::new();
    if let Some(label) = request.approve_label {
        actions.push(action(Act::Approve, label, "a", "check"));
    }
    actions.push(action(Act::Review, request.review_label, "enter", "eye"));
    actions.push(action(Act::Decline, request.decline_label, "d", "x"));
    actions
}

pub(crate) fn finish_actions(finish: &FinishEntry) -> Vec<RowAction> {
    let mut actions = Vec::new();
    if let Some(label) = finish.one_click_label {
        actions.push(action(Act::Land, label, "a", "check"));
    }
    actions.push(action(
        Act::OpenFinish,
        "Open Finish",
        "enter",
        "flag-checkered",
    ));
    actions
}

pub(crate) fn agent_actions(agent: &AgentEntry) -> Vec<RowAction> {
    let review = action(Act::ReviewTurn, "Review Turn", "r", "file-diff");
    let message = action(Act::Message, "Message…", "m", "message-square-plus");
    let has_turns = agent.turn_count > 0;
    let mut actions = match agent.need() {
        Some(AgentNeed::Blocked) => vec![action(Act::Answer, "Answer", "a", "keyboard")],
        Some(AgentNeed::HeldMessages) => vec![action(
            Act::InsertHeld,
            "Insert Message",
            "a",
            "message-square",
        )],
        None if has_turns => vec![review.clone()],
        None => vec![message.clone()],
    };
    let mut add = |more: RowAction| {
        if !actions.iter().any(|a| a.act == more.act) {
            actions.push(more);
        }
    };
    add(action(Act::Open, "Go to Terminal", "enter", "terminal"));
    if has_turns {
        add(review);
    }
    add(message);
    if agent.workspace.is_task {
        add(action(
            Act::FinishTask,
            "Finish Task…",
            "f",
            "flag-checkered",
        ));
    }
    if agent.workspace.overlaps > 0 {
        add(action(
            Act::Overlaps,
            "Show Overlapping Files…",
            "o",
            "files",
        ));
    }
    if agent.workspace.errors > 0 {
        add(action(
            Act::Problems,
            "Show Problems",
            "p",
            "triangle-alert",
        ));
    }
    actions
}

pub(crate) fn subagent_actions(subagent: &SubagentEntry) -> Vec<RowAction> {
    let mut actions = vec![action(Act::Open, "Go to Terminal", "enter", "terminal")];
    if subagent.worktree.is_some() {
        actions.push(action(
            Act::OpenWorktree,
            "Open Worktree",
            "w",
            "folder-open",
        ));
    }
    if subagent.report().is_some() {
        actions.push(action(Act::CopyReport, "Copy Report", "y", "copy"));
    }
    actions.push(action(
        Act::Message,
        format!("Message {}…", subagent.parent_name),
        "m",
        "message-square-plus",
    ));
    actions
}

pub(crate) fn message_actions(message: &MessageEntry) -> Vec<RowAction> {
    let mut actions = Vec::new();
    if !message.target_pane.is_empty() || message.target_folder.is_some() {
        actions.push(action(Act::Open, "Go to Receiver", "enter", "terminal"));
    }
    if !message.sender_pane.is_empty() || message.sender_folder.is_some() {
        actions.push(action(
            Act::OpenOther,
            "Go to Sender",
            "g",
            "corner-down-left",
        ));
    }
    actions.push(action(Act::CopyMessage, "Copy Message", "y", "copy"));
    actions
}

/// Nothing more happens to it, so Clear may hide it.
pub(crate) fn is_finished(message: &MessageEntry) -> bool {
    match message.status {
        MessageDeliveryStatus::Replied
        | MessageDeliveryStatus::Declined
        | MessageDeliveryStatus::Failed(_) => true,
        // A note from Impulse asks for no reply.
        MessageDeliveryStatus::Delivered => message.is_note,
        _ => false,
    }
}

/// The rows, and what decides when they're made again.
#[derive(Default)]
pub(crate) struct Listing {
    pub rows: Vec<Row>,
    /// A working ring turns in one of them.
    pub spins: bool,
    pub running: Vec<Instant>,
    pub ages: Vec<Instant>,
    pub message_ages: Vec<SystemTime>,
}

struct Builder<'a> {
    facts: &'a Facts,
    ui: &'a ListUi,
    now: Instant,
    out: Listing,
}

/// The rows for `facts` as `ui` has them.
pub(crate) fn list(
    facts: &Facts,
    ui: &ListUi,
    mode: Mode,
    now: Instant,
    now_system: SystemTime,
) -> Listing {
    let mut b = Builder {
        facts,
        ui,
        now,
        out: Listing::default(),
    };
    let in_scope = |repo: &str| {
        ui.workspace_filter.is_some()
            || facts.repositories < 2
            || ui.scope == RepoScope::All
            || facts.current_repo.as_deref() == Some(repo)
    };
    let ws_filter = ui.workspace_filter;
    let ws_root = ws_filter.and_then(|id| {
        facts.workspace_roots.get(&id).cloned().or_else(|| {
            facts
                .agents
                .iter()
                .find(|a| a.workspace.id == id)
                .map(|a| a.workspace.canonical_root.clone())
                .or_else(|| {
                    facts
                        .app_runners
                        .iter()
                        .find(|a| a.workspace_id == id)
                        .map(|a| a.canonical_root.clone())
                })
        })
    });
    let ws_name = ws_filter.and_then(|id| {
        facts
            .open_workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.name.as_str())
            .or_else(|| {
                facts
                    .agents
                    .iter()
                    .find(|a| a.workspace.id == id)
                    .map(|a| a.workspace.name.as_str())
            })
            .or_else(|| {
                facts
                    .app_runners
                    .iter()
                    .find(|a| a.workspace_id == id)
                    .map(|a| a.workspace_name.as_str())
            })
    });
    let matches_workspace = |workspace_id: u64| ws_filter.is_none_or(|id| id == workspace_id);

    let requests: Vec<&PendingRequestSummary> = facts
        .requests
        .iter()
        .filter(|request| match ws_filter {
            None => true,
            Some(_) => match (&request.repository, &ws_root) {
                (Some(repo), Some(root)) => repo == root,
                _ => ws_name.is_some_and(|name| request.requester.contains(name)),
            },
        })
        .collect();
    let finishes: Vec<&FinishEntry> = facts
        .finishes
        .iter()
        .filter(|finish| match ws_filter {
            None => true,
            Some(id) => {
                finish.workspace_id == Some(id)
                    || (finish.workspace_id.is_none()
                        && ws_name.is_some_and(|name| finish.task_name == name))
            }
        })
        .collect();
    let needing: Vec<&AgentEntry> = facts
        .agents
        .iter()
        .filter(|a| a.need().is_some() && matches_workspace(a.workspace.id))
        .collect();
    let count = requests.len() + finishes.len() + needing.len();
    if count > 0 && b.section(SectionKey::NeedsYou, "Needs You".into(), count) {
        for request in requests {
            b.out.ages.push(request.created_at);
            let row = Row::Request {
                request: request.clone(),
                age: format_elapsed(elapsed(now, request.created_at)).into(),
                selected: b.selected(&RowKey::Request(request.id)),
            };
            b.out.rows.push(row);
        }
        for finish in finishes {
            let row = Row::Finish {
                finish: finish.clone(),
                selected: b.selected(&RowKey::Finish(finish.view)),
            };
            b.out.rows.push(row);
        }
        for agent in &needing {
            b.agent(agent, None, 0);
        }
    }

    // The other agents and running App Runner servers, grouped by repository
    // and workspace topology (App Runner entries at the top of each workspace).
    let mut repositories: Vec<(&str, &str)> = Vec::new();
    let others: Vec<&AgentEntry> = facts
        .agents
        .iter()
        .filter(|a| a.need().is_none() && a.state != AgentState::Exited)
        .filter(|a| in_scope(&a.workspace.repo_key) && matches_workspace(a.workspace.id))
        .collect();
    let apps: Vec<&AppRunnerEntry> = facts
        .app_runners
        .iter()
        .filter(|app| in_scope(&app.repo_key) && matches_workspace(app.workspace_id))
        .collect();
    for agent in &others {
        let key = agent.workspace.repo_key.as_str();
        if !repositories.iter().any(|(k, _)| *k == key) {
            repositories.push((key, agent.workspace.repo_name.as_str()));
        }
    }
    for app in &apps {
        let key = app.repo_key.as_str();
        if !repositories.iter().any(|(k, _)| *k == key) {
            repositories.push((key, app.repo_name.as_str()));
        }
    }
    struct WorkspaceBucket<'a> {
        id: u64,
        name: &'a str,
        canonical_root: &'a str,
        is_task: bool,
        requested_from: Option<&'a str>,
        apps: Vec<&'a AppRunnerEntry>,
        agents: Vec<&'a AgentEntry>,
    }
    for (repo, name) in repositories {
        let mut workspaces: Vec<WorkspaceBucket<'_>> = Vec::new();
        for agent in others.iter().filter(|a| a.workspace.repo_key == repo) {
            match workspaces.iter_mut().find(|w| w.id == agent.workspace.id) {
                Some(bucket) => bucket.agents.push(agent),
                None => workspaces.push(WorkspaceBucket {
                    id: agent.workspace.id,
                    name: agent.workspace.name.as_str(),
                    canonical_root: agent.workspace.canonical_root.as_str(),
                    is_task: agent.workspace.is_task,
                    requested_from: agent.workspace.requested_from.as_deref(),
                    apps: Vec::new(),
                    agents: vec![agent],
                }),
            }
        }
        for app in apps.iter().filter(|a| a.repo_key == repo) {
            match workspaces.iter_mut().find(|w| w.id == app.workspace_id) {
                Some(bucket) => bucket.apps.push(app),
                None => workspaces.push(WorkspaceBucket {
                    id: app.workspace_id,
                    name: app.workspace_name.as_str(),
                    canonical_root: app.canonical_root.as_str(),
                    is_task: app.is_task,
                    requested_from: app.requested_from.as_deref(),
                    apps: vec![app],
                    agents: Vec::new(),
                }),
            }
        }
        let items: usize = workspaces
            .iter()
            .map(|w| w.apps.len() + w.agents.len())
            .sum();
        if !b.section(
            SectionKey::Repository(repo.to_string()),
            name.to_string().into(),
            items,
        ) {
            continue;
        }
        let nodes: Vec<TopologyNode> = workspaces
            .iter()
            .map(|w| TopologyNode {
                canonical_root: w.canonical_root.to_string(),
                workspace_name: w.name.to_string(),
                is_task: w.is_task,
                requested_from: w.requested_from.map(str::to_string),
            })
            .collect();
        for placed in order_repo_topology(&nodes, &facts.workspace_names) {
            let bucket = &workspaces[placed.index];
            let indent = placed.depth.min(4);
            for app in &bucket.apps {
                b.app_runner(app, indent);
            }
            for agent in &bucket.agents {
                b.agent(agent, placed.parent_label.clone(), indent);
            }
        }
    }

    // Waits of a terminal without an agent of its own (someone running
    // `impulse tasks wait`).
    for wait in &facts.waits {
        if !facts.agents.iter().any(|a| a.pane == wait.waiter_pane) {
            let matches = match ws_filter {
                None => true,
                Some(id) => facts.pane_workspaces.get(&wait.waiter_pane) == Some(&id),
            };
            if matches {
                b.wait(wait, None, true, 0);
            }
        }
    }

    if mode == Mode::Full {
        // One that waits for approval is its request's row.
        let asked = facts
            .requests
            .iter()
            .any(|r| r.kind == RequestKind::SendMessage);
        let matches_message_ws = |m: &MessageEntry| match ws_filter {
            None => true,
            Some(id) => {
                facts.pane_workspaces.get(&m.sender_pane) == Some(&id)
                    || facts.pane_workspaces.get(&m.target_pane) == Some(&id)
                    || ws_root.as_deref().is_some_and(|root| {
                        m.sender_folder.as_deref() == Some(root)
                            || m.target_folder.as_deref() == Some(root)
                    })
                    || facts.agents.iter().any(|a| {
                        a.workspace.id == id && (a.pane == m.sender_pane || a.pane == m.target_pane)
                    })
            }
        };
        let shown: Vec<&MessageEntry> = facts
            .messages
            .iter()
            .filter(|m| ui.show_hidden || !m.hidden)
            .filter(|m| m.repo_key.as_deref().is_none_or(in_scope))
            .filter(|m| matches_message_ws(m))
            .filter(|m| !asked || m.status != MessageDeliveryStatus::AwaitingApproval)
            .collect();
        if !shown.is_empty() {
            let clearable = shown.iter().any(|m| !m.hidden && is_finished(m));
            if b.section(SectionKey::Messages, "Messages".into(), shown.len()) {
                for message in &shown {
                    b.out.message_ages.push(message.sent);
                    let age = now_system.duration_since(message.sent).unwrap_or_default();
                    let row = Row::Message {
                        message: (*message).clone(),
                        age: format_elapsed(age.as_secs()).into(),
                        selected: b.selected(&RowKey::Message(message.key.clone())),
                    };
                    b.out.rows.push(row);
                }
            }
            for row in &mut b.out.rows {
                if let Row::Section {
                    key: SectionKey::Messages,
                    clearable: shown,
                    ..
                } = row
                {
                    *shown = clearable;
                }
            }
        }
    }

    if b.out.rows.is_empty() {
        b.out.rows.push(Row::Empty);
    } else {
        b.out.rows.push(Row::End);
    }
    b.out
}

fn elapsed(now: Instant, since: Instant) -> u64 {
    now.saturating_duration_since(since).as_secs()
}

impl Builder<'_> {
    fn selected(&self, key: &RowKey) -> bool {
        self.ui.selected.as_ref() == Some(key)
    }

    /// A heading; whether its rows are to be listed.
    fn section(&mut self, key: SectionKey, title: SharedString, count: usize) -> bool {
        let collapsed = self.ui.collapsed.contains(&key);
        let selected = self.selected(&RowKey::Section(key.clone()));
        self.out.rows.push(Row::Section {
            key,
            title,
            count,
            collapsed,
            clearable: false,
            selected,
        });
        !collapsed
    }

    fn app_runner(&mut self, app: &AppRunnerEntry, indent: usize) {
        self.out.running.push(app.started);
        let row = Row::AppRunner {
            app: app.clone(),
            indent,
            uptime: app.uptime(self.now).into(),
            selected: self.selected(&RowKey::AppRunner(app.workspace_id, app.port)),
        };
        self.out.rows.push(row);
    }

    /// An agent with its waits and subagents under it.
    fn agent(&mut self, agent: &AgentEntry, parent: Option<String>, indent: usize) {
        self.out.ages.push(agent.since);
        self.out.spins |= agent.state == AgentState::Working && agent.need().is_none();
        let row = Row::Agent {
            agent: agent.clone(),
            parent,
            indent,
            age: format_state_duration(elapsed(self.now, agent.since)).into(),
            selected: self.selected(&RowKey::Agent(agent.terminal)),
        };
        self.out.rows.push(row);
        let facts = self.facts;
        for wait in facts.waits.iter().filter(|w| w.waiter_pane == agent.pane) {
            self.wait(wait, Some(agent.terminal), false, indent + 1);
        }
        let (running, finished): (Vec<_>, Vec<_>) = facts
            .subagents
            .iter()
            .filter(|s| s.parent == agent.terminal)
            .partition(|s| s.running);
        for subagent in running {
            self.subagent(subagent, indent + 1);
        }
        if finished.is_empty() {
            return;
        }
        let expanded = self.ui.finished_shown.contains(&agent.terminal);
        let row = Row::Finished {
            terminal: agent.terminal,
            count: finished.len(),
            indent: indent + 1,
            expanded,
            selected: self.selected(&RowKey::Finished(agent.terminal)),
        };
        self.out.rows.push(row);
        if expanded {
            for subagent in finished {
                self.subagent(subagent, indent + 2);
            }
        }
    }

    fn subagent(&mut self, subagent: &SubagentEntry, indent: usize) {
        if subagent.running {
            self.out.running.push(subagent.started);
        }
        let row = Row::Subagent {
            subagent: subagent.clone(),
            indent,
            duration: subagent.duration(self.now).into(),
            selected: self.selected(&RowKey::Subagent(subagent.parent, subagent.id.clone())),
        };
        self.out.rows.push(row);
    }

    fn wait(
        &mut self,
        wait: &ActivityWait,
        terminal: Option<EntityId>,
        alone: bool,
        indent: usize,
    ) {
        let row = Row::Wait {
            wait: wait.clone(),
            terminal,
            alone,
            indent,
            selected: self.selected(&RowKey::Wait(wait.wait_id)),
        };
        self.out.rows.push(row);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::Duration;

    use super::*;

    pub(crate) fn workspace(id: u64, name: &str, repo: &str, is_task: bool) -> WorkspaceEntry {
        WorkspaceEntry {
            id,
            name: name.into(),
            root: format!("/{repo}/{name}").into(),
            canonical_root: format!("/{repo}/{name}"),
            trusted: true,
            branch: name.into(),
            repo_key: repo.into(),
            repo_name: repo.into(),
            is_task,
            requested_from: None,
            brief: None,
            diff_stat: None,
            overlaps: 0,
            overlaps_with: String::new(),
            ports: String::new(),
            listening_ports: Vec::new(),
            errors: 0,
        }
    }

    pub(crate) fn agent(id: u64, state: AgentState, workspace: WorkspaceEntry) -> AgentEntry {
        AgentEntry {
            terminal: EntityId::from(id),
            pane: format!("p{id}"),
            agent_name: "Codex".into(),
            state,
            since: Instant::now(),
            held_from: None,
            asks: None,
            requested_tool: None,
            status_message: None,
            last_tool: None,
            last_message: None,
            turn_ended: None,
            turn_count: 0,
            workspace,
        }
    }

    fn subagent(parent: u64, id: &str, running: bool) -> SubagentEntry {
        let now = Instant::now();
        SubagentEntry {
            parent: EntityId::from(parent),
            id: id.into(),
            parent_name: "Codex".into(),
            label: id.into(),
            role: "Explore".into(),
            last_tool: None,
            running,
            started: now,
            finished: (!running).then_some(now),
            worktree: None,
            edits_shared_checkout: false,
            awaits_report: false,
            result: None,
        }
    }

    fn wait(id: u64, waiter: u64, target: u64) -> ActivityWait {
        ActivityWait {
            wait_id: id,
            waiter_pane: format!("p{waiter}"),
            waiter_label: format!("agent {waiter}"),
            target_pane: format!("p{target}"),
            target_label: format!("agent {target}"),
        }
    }

    fn request(id: u64) -> PendingRequestSummary {
        PendingRequestSummary {
            id,
            created_at: Instant::now(),
            kind: RequestKind::SendMessage,
            title: "Send a message".into(),
            requester: "Codex in main".into(),
            repository: None,
            summary: None,
            review_label: "Review…",
            approve_label: Some("Send"),
            decline_label: "Decline",
        }
    }

    fn message(key: &str, status: MessageDeliveryStatus) -> MessageEntry {
        MessageEntry {
            key: key.into(),
            id: key.into(),
            sender_pane: "p1".into(),
            sender_folder: None,
            sender_label: "main".into(),
            target_pane: "p2".into(),
            target_folder: None,
            target_label: "fix".into(),
            target_agent: "Codex".into(),
            body_preview: "Status?".into(),
            full_body: "Status?".into(),
            reply_preview: None,
            full_reply: None,
            status,
            waiting_for: None,
            is_note: false,
            is_historical: false,
            saved_key: None,
            repo_key: None,
            hidden: false,
            sent: SystemTime::now(),
        }
    }

    fn rows(facts: &Facts, ui: &ListUi) -> Vec<Row> {
        list(facts, ui, Mode::Full, Instant::now(), SystemTime::now()).rows
    }

    fn keys(rows: &[Row]) -> Vec<RowKey> {
        rows.iter().filter_map(Row::key).collect()
    }

    /// main (working) started fix (blocked) and docs (working); a second
    /// repository has a finished agent.
    fn busy() -> Facts {
        let main = agent(1, AgentState::Working, workspace(1, "main", "repo", false));
        let mut fix = agent(2, AgentState::NeedsInput, workspace(2, "fix", "repo", true));
        fix.workspace.requested_from = Some("/repo/main".into());
        let mut docs = agent(3, AgentState::Working, workspace(3, "docs", "repo", true));
        docs.workspace.requested_from = Some("/repo/fix".into());
        let other = agent(4, AgentState::Done, workspace(4, "site", "other", false));
        Facts {
            requests: vec![request(7)],
            agents: vec![main, fix, docs, other],
            subagents: vec![
                subagent(1, "map", true),
                subagent(1, "old", false),
                subagent(2, "probe", true),
            ],
            waits: vec![wait(1, 1, 2), wait(2, 2, 3)],
            repositories: 2,
            current_repo: Some("other".into()),
            ..Default::default()
        }
    }

    #[test]
    fn what_needs_you_comes_first_and_nothing_is_listed_twice() {
        let facts = busy();
        let rows = rows(&facts, &ListUi::default());
        let id = |n: u64| EntityId::from(n);
        let repo = |name: &str| RowKey::Section(SectionKey::Repository(name.into()));
        assert_eq!(
            keys(&rows),
            vec![
                RowKey::Section(SectionKey::NeedsYou),
                RowKey::Request(7),
                RowKey::Agent(id(2)),
                RowKey::Wait(2),
                RowKey::Subagent(id(2), "probe".into()),
                repo("repo"),
                RowKey::Agent(id(1)),
                RowKey::Wait(1),
                RowKey::Subagent(id(1), "map".into()),
                RowKey::Finished(id(1)),
                RowKey::Agent(id(3)),
                repo("other"),
                RowKey::Agent(id(4)),
            ]
        );
        let all = keys(&rows);
        let unique: HashSet<&RowKey> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn the_count_is_the_rows_under_needs_you() {
        let mut facts = busy();
        facts.agents[3].held_from = Some("main".into());
        facts.finishes = vec![FinishEntry {
            view: EntityId::from(90),
            workspace_id: None,
            task_name: "docs".into(),
            repository: "repo".into(),
            requester: None,
            one_click_label: Some("Land"),
            detail: String::new(),
            needs_landing_choice: false,
            failed: false,
        }];
        let rows = rows(&facts, &ListUi::default());
        let listed = rows.iter().filter(|r| r.needs_you()).count();
        assert_eq!(listed, facts.counts().needs_you());
        assert_eq!(listed, 4);
        assert!(matches!(
            &rows[0],
            Row::Section {
                key: SectionKey::NeedsYou,
                count: 4,
                ..
            }
        ));
    }

    #[test]
    fn the_scope_never_hides_what_needs_you() {
        let facts = busy();
        let ui = ListUi {
            scope: RepoScope::Current,
            ..Default::default()
        };
        let keys = keys(&rows(&facts, &ui));
        assert!(keys.contains(&RowKey::Agent(EntityId::from(2))));
        assert!(!keys.contains(&RowKey::Agent(EntityId::from(1))));
        assert!(keys.contains(&RowKey::Agent(EntityId::from(4))));
    }

    #[test]
    fn a_task_whose_starter_moved_up_says_where_it_came_from() {
        let mut facts = busy();
        facts
            .workspace_names
            .insert("/repo/main".into(), "main".into());
        // main needs the user now, so the tasks it started are on their own.
        facts.agents[0].state = AgentState::NeedsInput;
        facts.agents[1].state = AgentState::Working;
        let rows = rows(&facts, &ListUi::default());
        let fix = rows.iter().find_map(|r| match r {
            Row::Agent {
                agent,
                parent,
                indent,
                ..
            } if agent.workspace.name == "fix" => Some((parent.clone(), *indent)),
            _ => None,
        });
        assert_eq!(fix, Some((Some("main".into()), 0)));
    }

    #[test]
    fn empty_sections_are_not_drawn() {
        let rows = rows(&Facts::default(), &ListUi::default());
        assert_eq!(rows, vec![Row::Empty]);
        let facts = Facts {
            agents: vec![agent(1, AgentState::Idle, workspace(1, "main", "r", false))],
            ..Default::default()
        };
        let sections = super::tests::rows(&facts, &ListUi::default())
            .iter()
            .filter(|r| matches!(r, Row::Section { .. }))
            .count();
        assert_eq!(sections, 1);
    }

    #[test]
    fn a_collapsed_section_keeps_its_heading_and_count() {
        let facts = busy();
        let ui = ListUi {
            collapsed: HashSet::from([SectionKey::NeedsYou]),
            ..Default::default()
        };
        let rows = rows(&facts, &ui);
        assert!(matches!(
            &rows[0],
            Row::Section {
                count: 2,
                collapsed: true,
                ..
            }
        ));
        assert!(!rows.iter().any(Row::needs_you));
    }

    #[test]
    fn the_menu_has_the_same_rows_without_messages() {
        let mut facts = busy();
        facts.messages = vec![message("m1", MessageDeliveryStatus::Replied)];
        let ui = ListUi::default();
        let menu = list(&facts, &ui, Mode::Menu, Instant::now(), SystemTime::now()).rows;
        let full = keys(&rows(&facts, &ui));
        assert!(full.contains(&RowKey::Message("m1".into())));
        assert_eq!(keys(&menu), full[..full.len() - 2]);
    }

    #[test]
    fn hidden_messages_come_back_when_asked_for() {
        let mut cleared = message("m1", MessageDeliveryStatus::Replied);
        cleared.hidden = true;
        let facts = Facts {
            messages: vec![cleared, message("m2", MessageDeliveryStatus::Queued)],
            ..Default::default()
        };
        let mut ui = ListUi::default();
        let shown = rows(&facts, &ui);
        assert!(!keys(&shown).contains(&RowKey::Message("m1".into())));
        // Nothing left that Clear would hide.
        assert!(matches!(
            &shown[0],
            Row::Section {
                clearable: false,
                count: 1,
                ..
            }
        ));
        ui.show_hidden = true;
        assert!(keys(&rows(&facts, &ui)).contains(&RowKey::Message("m1".into())));
        assert_eq!(facts.hidden_messages(), 1);
    }

    #[test]
    fn a_message_waiting_for_approval_is_only_its_request() {
        let facts = Facts {
            requests: vec![request(7)],
            messages: vec![message("m1", MessageDeliveryStatus::AwaitingApproval)],
            ..Default::default()
        };
        let keys = keys(&rows(&facts, &ListUi::default()));
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&RowKey::Request(7)));
    }

    fn row_of(summary: &str, mode: Mode) -> Row {
        let mut asked = request(7);
        asked.summary = Some(summary.into());
        let facts = Facts {
            requests: vec![asked],
            ..Default::default()
        };
        let now = Instant::now();
        list(&facts, &ListUi::default(), mode, now, SystemTime::now())
            .rows
            .into_iter()
            .find(|r| r.key() == Some(RowKey::Request(7)))
            .unwrap()
    }

    #[test]
    fn a_request_says_what_it_asks_before_who_asks() {
        let row = row_of("Delete the\nold \u{202E}cache", Mode::Menu);
        assert!(
            row.spoken().starts_with(
                "Send a message: Delete the old \\u{202E}cache, asked by Codex in main"
            ),
            "{}",
            row.spoken()
        );
        assert!(row_of(&"x".repeat(5000), Mode::Full)
            .spoken()
            .contains("x…, asked by"));
    }

    #[test]
    fn a_menu_row_has_room_for_what_a_request_asks() {
        let bare = row_of("", Mode::Menu);
        assert_eq!(
            (bare.summary(), bare.height_for(Mode::Menu)),
            (None, NEEDS_YOU_CARD_HEIGHT)
        );
        assert_eq!(bare.height_for(Mode::Full), FULL_ACTION_CARD_HEIGHT);
        for (text, lines) in [
            ("short", 1.),
            (&*"word ".repeat(12), 2.),
            (&*"word ".repeat(500), 3.),
        ] {
            let menu_row = row_of(text, Mode::Menu);
            assert!(menu_row.summary().unwrap().starts_with(&text[..5]));
            assert_eq!(
                menu_row.height_for(Mode::Menu),
                NEEDS_YOU_CARD_HEIGHT + lines * SUMMARY_LINE_HEIGHT
            );
            let full_row = row_of(text, Mode::Full);
            assert_eq!(
                full_row.height_for(Mode::Full),
                FULL_ACTION_CARD_HEIGHT
                    + FULL_SUMMARY_GAP
                    + FULL_MESSAGE_PREVIEW_CHROME
                    + lines * FULL_SUMMARY_LINE_HEIGHT
            );
        }
        let whole = row_of(&"word ".repeat(500), Mode::Menu).summary().unwrap();
        assert!(whole.ends_with('…'), "a cut one says so");
    }

    #[test]
    fn row_height_for_and_kind_badges_cover_full_and_menu_modes() {
        let ws = workspace(1, "trailhead", "trailhead", true);
        let mut new_task = request(1);
        new_task.kind = RequestKind::NewTask;
        new_task.summary = Some("Add cache".into());
        let new_task_row = Row::Request {
            request: new_task,
            age: "just now".into(),
            selected: false,
        };
        assert_eq!(new_task_row.kind_badge(), Some("New Task"));
        assert_eq!(
            new_task_row.height_for(Mode::Menu),
            NEEDS_YOU_CARD_HEIGHT + SUMMARY_LINE_HEIGHT
        );
        assert_eq!(
            new_task_row.height_for(Mode::Full),
            FULL_ACTION_CARD_HEIGHT + FULL_SUMMARY_GAP + FULL_SUMMARY_LINE_HEIGHT
        );

        let mut msg_req = request(2);
        msg_req.kind = RequestKind::SendMessage;
        msg_req.summary = Some("Please re-run tests".into());
        let msg_row = Row::Request {
            request: msg_req,
            age: "10s ago".into(),
            selected: false,
        };
        assert_eq!(msg_row.kind_badge(), Some("Send Message"));
        assert_eq!(
            msg_row.height_for(Mode::Full),
            FULL_ACTION_CARD_HEIGHT
                + FULL_SUMMARY_GAP
                + FULL_MESSAGE_PREVIEW_CHROME
                + FULL_SUMMARY_LINE_HEIGHT
        );

        let mut archive_req = request(3);
        archive_req.kind = RequestKind::ArchiveTask;
        assert_eq!(
            Row::Request {
                request: archive_req,
                age: "1m ago".into(),
                selected: false,
            }
            .kind_badge(),
            Some("Archive Task")
        );

        let mut open_ws_req = request(4);
        open_ws_req.kind = RequestKind::OpenWorkspace;
        assert_eq!(
            Row::Request {
                request: open_ws_req,
                age: "1m ago".into(),
                selected: false,
            }
            .kind_badge(),
            Some("Workspace")
        );

        let finish_row = Row::Finish {
            finish: FinishEntry {
                view: EntityId::from(50),
                workspace_id: Some(1),
                task_name: "trailhead".into(),
                repository: "trailhead".into(),
                requester: Some("Claude Code".into()),
                one_click_label: Some("Land"),
                detail: "Merge 2 commits into main".into(),
                needs_landing_choice: false,
                failed: false,
            },
            selected: false,
        };
        assert_eq!(finish_row.kind_badge(), Some("Finish Task"));
        assert_eq!(
            finish_row.height_for(Mode::Full),
            FULL_ACTION_CARD_HEIGHT + FULL_SUMMARY_GAP + FULL_SUMMARY_LINE_HEIGHT
        );
        assert_eq!(
            finish_row.height_for(Mode::Menu),
            NEEDS_YOU_CARD_HEIGHT + SUMMARY_LINE_HEIGHT
        );

        let mut perm_agent = agent(10, AgentState::NeedsInput, ws.clone());
        perm_agent.requested_tool = Some("Bash".into());
        let perm_row = Row::Agent {
            agent: perm_agent,
            parent: None,
            indent: 0,
            age: "15s".into(),
            selected: false,
        };
        assert_eq!(perm_row.kind_badge(), Some("Permission"));
        assert_eq!(perm_row.height_for(Mode::Full), FULL_ACTION_CARD_HEIGHT);
        assert_eq!(perm_row.height_for(Mode::Menu), NEEDS_YOU_CARD_HEIGHT);

        let input_row = Row::Agent {
            agent: agent(11, AgentState::NeedsInput, ws.clone()),
            parent: None,
            indent: 0,
            age: "15s".into(),
            selected: false,
        };
        assert_eq!(input_row.kind_badge(), Some("Needs Input"));

        let mut held_agent = agent(12, AgentState::Idle, ws.clone());
        held_agent.held_from = Some("main".into());
        let held_row = Row::Agent {
            agent: held_agent,
            parent: None,
            indent: 0,
            age: "15s".into(),
            selected: false,
        };
        assert_eq!(held_row.kind_badge(), Some("Held Message"));

        let done_row = Row::Agent {
            agent: agent(13, AgentState::Done, ws),
            parent: None,
            indent: 0,
            age: "2m".into(),
            selected: false,
        };
        assert_eq!(done_row.kind_badge(), None);
        assert_eq!(done_row.height_for(Mode::Full), FULL_AGENT_CARD_HEIGHT);
        assert_eq!(done_row.height_for(Mode::Menu), ROW_HEIGHT);

        let section = Row::Section {
            key: SectionKey::NeedsYou,
            title: "Needs You".into(),
            count: 1,
            collapsed: false,
            clearable: false,
            selected: false,
        };
        assert_eq!(section.height_for(Mode::Full), FULL_SECTION_HEIGHT);
        assert_eq!(section.height_for(Mode::Menu), SECTION_HEIGHT);
    }

    #[test]
    fn only_messages_nothing_more_happens_to_are_finished() {
        use MessageDeliveryStatus as S;
        for (status, finished) in [
            (S::Replied, true),
            (S::Declined, true),
            (S::Failed("gone".into()), true),
            (S::Delivered, false),
            (S::Queued, false),
            (S::WaitingOnDraft, false),
            (S::AwaitingApproval, false),
        ] {
            assert_eq!(is_finished(&message("m", status)), finished);
        }
        let mut note = message("m", S::Delivered);
        note.is_note = true;
        assert!(is_finished(&note));
    }

    #[test]
    fn a_blocked_agent_says_what_it_asks() {
        let mut blocked = agent(
            1,
            AgentState::NeedsInput,
            workspace(1, "main", "repo", false),
        );
        assert_eq!(blocked.headline(), "Waits for an answer in its terminal");
        blocked.requested_tool = Some("Bash".into());
        assert_eq!(blocked.headline(), "Asks to use Bash");
        blocked.status_message = Some("Codex needs your permission".into());
        blocked.asks = Some("cargo test\n--workspace".into());
        assert_eq!(blocked.headline(), "Bash: cargo test --workspace");
        // The question before a held message.
        blocked.held_from = Some("main".into());
        assert_eq!(blocked.headline(), "Bash: cargo test --workspace");
    }

    #[test]
    fn rows_lead_with_what_the_agent_does_or_said() {
        let mut a = agent(1, AgentState::Working, workspace(1, "main", "repo", false));
        assert_eq!(a.headline(), "Working");
        a.last_tool = Some("Edit".into());
        assert_eq!(a.headline(), "Using Edit");
        a.state = AgentState::Done;
        a.last_message = Some("Fixed it.".into());
        assert_eq!(a.headline(), "Fixed it.");
        a.last_message = Some("## Fixed\n\n- `my_fn` in **src/*.rs**".into());
        assert_eq!(a.headline(), "Fixed my_fn in src/*.rs");
        a.last_message = Some("Fixed it.".into());
        a.turn_ended = Some("failed");
        assert_eq!(a.headline(), "Failed: Fixed it.");
        assert_eq!(a.place(), "Codex · main");
    }

    #[test]
    fn every_action_has_a_key_and_no_two_share_one() {
        let mut facts = busy();
        for agent in &mut facts.agents {
            agent.turn_count = 2;
            agent.workspace.is_task = true;
            agent.workspace.overlaps = 1;
            agent.workspace.errors = 1;
        }
        facts.subagents[0].worktree = Some("/w".into());
        facts.subagents[0].result = Some("Done".into());
        facts.messages = vec![message("m1", MessageDeliveryStatus::Replied)];
        for row in rows(&facts, &ListUi::default()) {
            let actions = row.actions();
            let keys: HashSet<&str> = actions.iter().map(|a| a.key).collect();
            assert_eq!(keys.len(), actions.len(), "{actions:?}");
            assert!(!keys.contains(""));
            for taken in ["j", "k", "h", "l", "s", "x", "z", "escape"] {
                assert!(!keys.contains(taken), "{taken} moves or filters");
            }
        }
    }

    #[test]
    fn a_blocked_agent_is_answered_not_messaged_first() {
        let blocked = agent(
            1,
            AgentState::NeedsInput,
            workspace(1, "main", "repo", false),
        );
        assert_eq!(agent_actions(&blocked)[0].act, Act::Answer);
        let mut held = agent(1, AgentState::Idle, workspace(1, "main", "repo", false));
        held.held_from = Some("fix".into());
        assert_eq!(agent_actions(&held)[0].act, Act::InsertHeld);
    }

    #[test]
    fn a_new_row_leaves_the_ones_below_equal() {
        let mut facts = busy();
        let now = Instant::now();
        let system = SystemTime::now();
        let ui = ListUi::default();
        let before = list(&facts, &ui, Mode::Full, now, system).rows;
        facts.requests.insert(0, request(8));
        let after = list(&facts, &ui, Mode::Full, now, system).rows;
        assert_eq!(before[1..], after[2..]);
    }

    #[test]
    fn finished_subagents_never_wake_the_clock() {
        let mut facts = busy();
        facts.subagents = vec![subagent(1, "old", false)];
        facts.subagents[0].finished = Some(facts.subagents[0].started + Duration::from_secs(12));
        let ui = ListUi {
            finished_shown: HashSet::from([EntityId::from(1)]),
            ..Default::default()
        };
        let listing = list(&facts, &ui, Mode::Full, Instant::now(), SystemTime::now());
        assert!(listing.running.is_empty());
        assert!(listing.rows.iter().any(
            |r| matches!(r, Row::Subagent { duration, .. } if duration.as_ref() == "Ran 12s")
        ));
    }

    #[test]
    fn agent_question_and_headline_reveal_hidden_characters() {
        let mut a = agent(
            1,
            AgentState::NeedsInput,
            workspace(1, "main", "repo", false),
        );
        a.requested_tool = Some("Bash".into());
        a.asks = Some("rm -rf \u{202E}safe".into());
        assert_eq!(a.question().as_deref(), Some("Bash: rm -rf \\u{202E}safe"));

        a.asks = None;
        a.status_message = Some("Need\u{200B}input".into());
        assert_eq!(a.question().as_deref(), Some("Need\\u{200B}input"));

        a.state = AgentState::Working;
        a.status_message = Some("Running \u{202E}ok".into());
        assert_eq!(a.headline(), "Running \\u{202E}ok");

        a.state = AgentState::Done;
        a.status_message = None;
        a.turn_ended = Some("failed");
        a.last_message = Some("Error \u{2066}hidden".into());
        assert_eq!(a.headline(), "Failed: Error \\u{2066}hidden");
    }

    fn app_runner(
        ws_id: u64,
        ws_name: &str,
        repo: &str,
        port: u16,
        process: &str,
        has_agent: bool,
        started: Instant,
    ) -> AppRunnerEntry {
        AppRunnerEntry {
            workspace_id: ws_id,
            workspace_name: ws_name.into(),
            canonical_root: format!("/{repo}/{ws_name}"),
            repo_key: repo.into(),
            repo_name: repo.into(),
            is_task: false,
            requested_from: None,
            port,
            pid: 4242,
            process: process.into(),
            has_agent,
            started,
        }
    }

    #[test]
    fn header_summary_formats_running_apps_and_omits_zero_counts() {
        let mut counts = AgentCounts::default();
        assert_eq!(header_summary(&counts, 0), None);
        assert_eq!(header_summary(&counts, 1).as_deref(), Some("1 app running"));
        assert_eq!(
            header_summary(&counts, 3).as_deref(),
            Some("3 apps running")
        );

        counts.add_agent(AgentState::NeedsInput, false);
        counts.add_agent(AgentState::Done, false);
        counts.add_agent(AgentState::Working, false);
        counts.add_agent(AgentState::Working, false);
        assert_eq!(
            header_summary(&counts, 2).as_deref(),
            Some("1 needs you · 1 finished · 2 working · 2 apps running")
        );
    }

    #[test]
    fn workspace_filter_pills_include_agent_and_app_workspaces_and_filter_rows() {
        let now = Instant::now();
        let ws1 = workspace(1, "trailhead", "trailhead", false);
        let ws2 = workspace(2, "ridge-api", "ridge-api", false);
        let mut a1 = agent(1, AgentState::NeedsInput, ws1);
        a1.requested_tool = Some("Bash".into());
        a1.asks = Some("cargo test".into());
        assert!(a1.is_permission_request());

        let a2 = agent(2, AgentState::Working, ws2);
        let app1 = app_runner(
            1,
            "trailhead",
            "trailhead",
            3000,
            "vite",
            true,
            now - Duration::from_secs(75),
        );
        let app3 = app_runner(
            3,
            "docs-only",
            "docs-only",
            4000,
            "",
            false,
            now - Duration::from_secs(45),
        );

        let facts = Facts {
            agents: vec![a1, a2],
            app_runners: vec![app1, app3],
            repositories: 3,
            current_repo: Some("ridge-api".into()),
            open_workspaces: vec![
                WorkspaceFilterOption {
                    id: 1,
                    name: "trailhead".into(),
                },
                WorkspaceFilterOption {
                    id: 2,
                    name: "ridge-api".into(),
                },
                WorkspaceFilterOption {
                    id: 3,
                    name: "docs-only".into(),
                },
                WorkspaceFilterOption {
                    id: 4,
                    name: "quiet-ws".into(),
                },
            ],
            ..Default::default()
        };

        // Pills include workspaces with agents or apps, skipping quiet workspaces.
        let pills = facts.workspace_filter_options(None);
        assert_eq!(
            pills,
            vec![
                WorkspaceFilterOption {
                    id: 1,
                    name: "trailhead".into()
                },
                WorkspaceFilterOption {
                    id: 2,
                    name: "ridge-api".into()
                },
                WorkspaceFilterOption {
                    id: 3,
                    name: "docs-only".into()
                },
            ]
        );
        // Active filter preserves an otherwise quiet open workspace so the user can clear it.
        assert_eq!(facts.workspace_filter_options(Some(4)).len(), 4);

        // Filtering to trailhead (id 1) even when RepoScope::Current points to ridge-api
        // shows trailhead's Needs You agent and its App Runner, hiding other workspaces.
        let ui = ListUi {
            scope: RepoScope::Current,
            workspace_filter: Some(1),
            ..Default::default()
        };
        let listing = list(&facts, &ui, Mode::Full, now, SystemTime::now());
        let listed_keys = keys(&listing.rows);
        assert!(listed_keys.contains(&RowKey::Agent(EntityId::from(1))));
        assert!(listed_keys.contains(&RowKey::AppRunner(1, 3000)));
        assert!(!listed_keys.contains(&RowKey::Agent(EntityId::from(2))));
        assert!(!listed_keys.contains(&RowKey::AppRunner(3, 4000)));
    }

    #[test]
    fn app_runner_rows_sit_at_top_of_workspace_group_with_uptime_and_titles() {
        let now = Instant::now();
        let ws = workspace(10, "trailhead", "trailhead", false);
        let a = agent(10, AgentState::Working, ws);
        let vite = app_runner(
            10,
            "trailhead",
            "trailhead",
            5173,
            "vite",
            true,
            now - Duration::from_secs(720),
        );
        let generic = app_runner(
            10,
            "trailhead",
            "trailhead",
            3000,
            "MainThread",
            false,
            now - Duration::from_secs(45),
        );

        assert_eq!(vite.title(), "vite :5173");
        assert_eq!(vite.subtitle(), "App Runner · started by trailhead agent");
        assert_eq!(vite.url(), "http://localhost:5173");
        assert_eq!(vite.uptime(now), "12m");

        assert_eq!(generic.title(), "Dev server :3000");
        assert_eq!(generic.subtitle(), "App Runner · trailhead");
        assert_eq!(generic.uptime(now), "45s");

        let facts = Facts {
            agents: vec![a],
            app_runners: vec![vite, generic],
            repositories: 1,
            ..Default::default()
        };
        let listing = list(
            &facts,
            &ListUi::default(),
            Mode::Full,
            now,
            SystemTime::now(),
        );
        assert_eq!(
            keys(&listing.rows),
            vec![
                RowKey::Section(SectionKey::Repository("trailhead".into())),
                RowKey::AppRunner(10, 5173),
                RowKey::AppRunner(10, 3000),
                RowKey::Agent(EntityId::from(10)),
            ]
        );
        // Section count includes both app runners and the agent (3 items).
        assert!(matches!(&listing.rows[0], Row::Section { count: 3, .. }));
        // App Runner start instants enter `listing.running` so uptime advances live.
        assert_eq!(listing.running.len(), 2);
        // Action keys for AppRunner are valid and unique.
        let app_row = &listing.rows[1];
        assert_eq!(app_row.actions()[0].act, Act::OpenUrl);
        assert_eq!(app_row.actions()[0].key, "enter");
    }

    #[test]
    fn row_heights_and_diff_hunks_remain_consistent_across_cards_and_ticks() {
        let now = Instant::now();
        let ws = workspace(1, "trailhead", "trailhead", true);
        let blocked = agent(1, AgentState::NeedsInput, ws.clone());
        let done = agent(2, AgentState::Done, ws);
        let app = app_runner(
            1,
            "trailhead",
            "trailhead",
            3000,
            "vite",
            true,
            now - Duration::from_secs(59),
        );

        let facts = Facts {
            agents: vec![blocked, done],
            app_runners: vec![app],
            repositories: 1,
            ..Default::default()
        };
        let before = list(
            &facts,
            &ListUi::default(),
            Mode::Full,
            now,
            SystemTime::now(),
        )
        .rows;
        // Verify fixed card/row heights.
        let blocked_row = before
            .iter()
            .find(|r| r.key() == Some(RowKey::Agent(EntityId::from(1))))
            .unwrap();
        let app_row = before
            .iter()
            .find(|r| r.key() == Some(RowKey::AppRunner(1, 3000)))
            .unwrap();
        let done_row = before
            .iter()
            .find(|r| r.key() == Some(RowKey::Agent(EntityId::from(2))))
            .unwrap();
        assert_eq!(blocked_row.height_for(Mode::Menu), NEEDS_YOU_CARD_HEIGHT);
        assert_eq!(blocked_row.height_for(Mode::Full), FULL_ACTION_CARD_HEIGHT);
        assert_eq!(app_row.height_for(Mode::Menu), APP_RUNNER_ROW_HEIGHT);
        assert_eq!(app_row.height_for(Mode::Full), FULL_APP_RUNNER_CARD_HEIGHT);
        assert_eq!(done_row.height_for(Mode::Menu), ROW_HEIGHT);
        assert_eq!(done_row.height_for(Mode::Full), FULL_AGENT_CARD_HEIGHT);

        // 1 second later only the App Runner's uptime rolls from "59s" -> "1m",
        // producing a single 1-row replacement hunk that leaves all other rows cached.
        let after = list(
            &facts,
            &ListUi::default(),
            Mode::Full,
            now + Duration::from_secs(1),
            SystemTime::now(),
        )
        .rows;
        let hunks = super::super::model::diff_hunks(&before, &after);
        let app_idx = before
            .iter()
            .position(|r| r.key() == Some(RowKey::AppRunner(1, 3000)))
            .unwrap();
        assert_eq!(hunks, vec![(app_idx..app_idx + 1, 1)]);
    }
}
