//! Structured lifecycle events, follower filter masks, DAG cycle checks for
//! `followers ∪ WaitGraph`, and per-task `last-turn.json` persistence.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::safe_fs;

/// Maximum number of lifecycle events retained in [`AgentEventLog`].
pub const EVENT_LOG_CAPACITY: usize = 500;

/// Maximum bytes read back from `.git/impulse/tasks/<task>/last-turn.json`.
const LAST_TURN_READ_LIMIT: u64 = 128 * 1024;

/// Maximum characters stored in `SavedLastTurn::last_message`.
const SAVED_MESSAGE_MAX_CHARS: usize = 8_000;

/// Structured hook/lifecycle event categories exposed by `poll_agent_events`
/// (`impulse tasks events`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEventKind {
    #[serde(alias = "TurnStarted", alias = "turnStarted")]
    TurnStarted,
    #[serde(alias = "TurnFinished", alias = "turnFinished")]
    TurnFinished,
    #[serde(alias = "TurnFailed", alias = "turnFailed")]
    TurnFailed,
    #[serde(alias = "NeedsInput", alias = "needsInput")]
    NeedsInput,
    #[serde(alias = "InputResolved", alias = "inputResolved")]
    InputResolved,
    #[serde(alias = "SubagentStarted", alias = "subagentStarted")]
    SubagentStarted,
    #[serde(alias = "SubagentStopped", alias = "subagentStopped")]
    SubagentStopped,
    #[serde(alias = "TaskCreated", alias = "taskCreated")]
    TaskCreated,
    #[serde(alias = "TaskFinishReady", alias = "taskFinishReady")]
    TaskFinishReady,
    #[serde(alias = "TaskArchived", alias = "taskArchived")]
    TaskArchived,
    #[serde(alias = "FileOverlap", alias = "fileOverlap")]
    FileOverlap,
    #[serde(alias = "AgentExited", alias = "agentExited")]
    AgentExited,
}

impl AgentEventKind {
    pub const ALL: [AgentEventKind; 12] = [
        AgentEventKind::TurnStarted,
        AgentEventKind::TurnFinished,
        AgentEventKind::TurnFailed,
        AgentEventKind::NeedsInput,
        AgentEventKind::InputResolved,
        AgentEventKind::SubagentStarted,
        AgentEventKind::SubagentStopped,
        AgentEventKind::TaskCreated,
        AgentEventKind::TaskFinishReady,
        AgentEventKind::TaskArchived,
        AgentEventKind::FileOverlap,
        AgentEventKind::AgentExited,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentEventKind::TurnStarted => "turn_started",
            AgentEventKind::TurnFinished => "turn_finished",
            AgentEventKind::TurnFailed => "turn_failed",
            AgentEventKind::NeedsInput => "needs_input",
            AgentEventKind::InputResolved => "input_resolved",
            AgentEventKind::SubagentStarted => "subagent_started",
            AgentEventKind::SubagentStopped => "subagent_stopped",
            AgentEventKind::TaskCreated => "task_created",
            AgentEventKind::TaskFinishReady => "task_finish_ready",
            AgentEventKind::TaskArchived => "task_archived",
            AgentEventKind::FileOverlap => "file_overlap",
            AgentEventKind::AgentExited => "agent_exited",
        }
    }

    /// Parses `snake_case`, `PascalCase`, or `camelCase` event names.
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized: String = raw
            .trim()
            .chars()
            .filter(|c| *c != '_' && *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        Some(match normalized.as_str() {
            "turnstarted" => AgentEventKind::TurnStarted,
            "turnfinished" | "turnend" => AgentEventKind::TurnFinished,
            "turnfailed" | "failed" => AgentEventKind::TurnFailed,
            "needsinput" => AgentEventKind::NeedsInput,
            "inputresolved" => AgentEventKind::InputResolved,
            "subagentstarted" => AgentEventKind::SubagentStarted,
            "subagentstopped" => AgentEventKind::SubagentStopped,
            "taskcreated" => AgentEventKind::TaskCreated,
            "taskfinishready" | "finishready" => AgentEventKind::TaskFinishReady,
            "taskarchived" | "archived" => AgentEventKind::TaskArchived,
            "fileoverlap" => AgentEventKind::FileOverlap,
            "agentexited" | "exited" => AgentEventKind::AgentExited,
            _ => return None,
        })
    }

    pub fn parse_set(names: &[String]) -> Result<BTreeSet<Self>, String> {
        let mut set = BTreeSet::new();
        for name in names {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.eq_ignore_ascii_case("all") {
                set.extend(Self::ALL);
                continue;
            }
            let kind = Self::parse(trimmed).ok_or_else(|| {
                format!(
                    "Unknown event kind '{trimmed}' (expected one of: {}).",
                    Self::ALL
                        .iter()
                        .map(|k| k.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            set.insert(kind);
        }
        Ok(set)
    }
}

/// One recorded lifecycle event in [`AgentEventLog`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLifecycleEvent {
    pub cursor: u64,
    pub kind: AgentEventKind,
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
    pub timestamp: SystemTime,
}

/// Event fields supplied when appending to [`AgentEventLog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewLifecycleEvent {
    pub kind: AgentEventKind,
    pub repository: Option<String>,
    pub task: String,
    pub path: String,
    pub pane: Option<String>,
    pub agent: Option<String>,
    pub detail: Option<String>,
    pub tool: Option<String>,
    pub files: Vec<String>,
    pub timestamp: SystemTime,
}

impl NewLifecycleEvent {
    pub fn new(
        kind: AgentEventKind,
        repository: Option<String>,
        task: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            repository,
            task: task.into(),
            path: path.into(),
            pane: None,
            agent: None,
            detail: None,
            tool: None,
            files: Vec::new(),
            timestamp: SystemTime::now(),
        }
    }
}

/// Filter criteria for [`AgentEventLog::poll`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventFilter {
    /// Canonical repository root (main checkout) to restrict events to.
    pub repository: Option<String>,
    /// Canonical workspace paths or task names to restrict events to (empty = all).
    pub tasks: BTreeSet<String>,
    /// Event kinds to include (`None` or empty = all).
    pub kinds: BTreeSet<AgentEventKind>,
}

impl EventFilter {
    pub fn matches(&self, event: &AgentLifecycleEvent) -> bool {
        if let Some(repo) = &self.repository {
            let repo_matches =
                event.repository.as_deref() == Some(repo.as_str()) || event.path == *repo;
            if !repo_matches {
                return false;
            }
        }
        if !self.tasks.is_empty()
            && !self.tasks.contains(&event.path)
            && !self.tasks.contains(&event.task)
        {
            return false;
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&event.kind) {
            return false;
        }
        true
    }
}

/// Result of querying [`AgentEventLog::poll`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventPollSlice {
    /// Cursor to pass on the next `poll_agent_events` call (`latest_cursor`).
    pub cursor: u64,
    /// True if events newer than `after_cursor` were already evicted from the
    /// 500-event ring buffer.
    pub dropped_older: bool,
    pub events: Vec<AgentLifecycleEvent>,
}

/// Bounded 500-event ring buffer of structured agent hook and task lifecycle events.
#[derive(Clone, Debug)]
pub struct AgentEventLog {
    events: VecDeque<AgentLifecycleEvent>,
    next_cursor: u64,
    capacity: usize,
}

impl Default for AgentEventLog {
    fn default() -> Self {
        Self::with_capacity(EVENT_LOG_CAPACITY)
    }
}

impl AgentEventLog {
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            events: VecDeque::with_capacity(cap),
            next_cursor: 0,
            capacity: cap,
        }
    }

    pub fn push(&mut self, new: NewLifecycleEvent) -> u64 {
        self.next_cursor += 1;
        let cursor = self.next_cursor;
        if self.events.len() >= self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(AgentLifecycleEvent {
            cursor,
            kind: new.kind,
            repository: new.repository,
            task: new.task,
            path: new.path,
            pane: new.pane,
            agent: new.agent,
            detail: new.detail,
            tool: new.tool,
            files: new.files,
            timestamp: new.timestamp,
        });
        cursor
    }

    pub fn latest_cursor(&self) -> u64 {
        self.next_cursor
    }

    pub fn oldest_cursor(&self) -> Option<u64> {
        self.events.front().map(|e| e.cursor)
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn all(&self) -> &VecDeque<AgentLifecycleEvent> {
        &self.events
    }

    /// Return all retained events with `event.cursor > after_cursor` matching
    /// `filter`, along with the current `latest_cursor`.
    pub fn poll(&self, after_cursor: u64, filter: &EventFilter) -> EventPollSlice {
        // After an app restart `self.next_cursor` restarts at 0 while callers
        // may still hold a higher cursor from the previous run. Flag
        // `dropped_older` and return all retained matching events so callers
        // reset their cursor instead of stalling until `next_cursor` catches up.
        let stale_future_cursor = after_cursor > self.next_cursor;
        let dropped_older = stale_future_cursor
            || (after_cursor > 0
                && self
                    .oldest_cursor()
                    .is_some_and(|oldest| after_cursor.saturating_add(1) < oldest));
        let effective_after = if stale_future_cursor { 0 } else { after_cursor };
        let events = self
            .events
            .iter()
            .filter(|e| e.cursor > effective_after && filter.matches(e))
            .cloned()
            .collect();
        EventPollSlice {
            cursor: self.next_cursor,
            dropped_older,
            events,
        }
    }
}

// MARK: Per-follower event filter mask & DAG cycle prevention

/// Per-follower lifecycle notification filter mask (`subscribe_task` / `Store::followers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowerEventMask {
    pub turn_end: bool,
    pub failed: bool,
    pub needs_input: bool,
    pub finish_ready: bool,
    pub exited: bool,
    pub archived: bool,
}

impl Default for FollowerEventMask {
    fn default() -> Self {
        Self::all()
    }
}

impl FollowerEventMask {
    pub const NAMES: [&'static str; 6] = [
        "turn_end",
        "failed",
        "needs_input",
        "finish_ready",
        "exited",
        "archived",
    ];

    pub const fn all() -> Self {
        Self {
            turn_end: true,
            failed: true,
            needs_input: true,
            finish_ready: true,
            exited: true,
            archived: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            turn_end: false,
            failed: false,
            needs_input: false,
            finish_ready: false,
            exited: false,
            archived: false,
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.turn_end
            && !self.failed
            && !self.needs_input
            && !self.finish_ready
            && !self.exited
            && !self.archived
    }

    pub const fn union(self, other: Self) -> Self {
        Self {
            turn_end: self.turn_end || other.turn_end,
            failed: self.failed || other.failed,
            needs_input: self.needs_input || other.needs_input,
            finish_ready: self.finish_ready || other.finish_ready,
            exited: self.exited || other.exited,
            archived: self.archived || other.archived,
        }
    }

    pub const fn without(self, other: Self) -> Self {
        Self {
            turn_end: self.turn_end && !other.turn_end,
            failed: self.failed && !other.failed,
            needs_input: self.needs_input && !other.needs_input,
            finish_ready: self.finish_ready && !other.finish_ready,
            exited: self.exited && !other.exited,
            archived: self.archived && !other.archived,
        }
    }

    pub fn parse_one(raw: &str) -> Option<Self> {
        let normalized: String = raw
            .trim()
            .chars()
            .filter(|c| *c != '_' && *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let mut mask = Self::none();
        match normalized.as_str() {
            "all" => return Some(Self::all()),
            "turnend" | "turnfinished" | "stopped" => mask.turn_end = true,
            "failed" | "turnfailed" => mask.failed = true,
            "needsinput" => mask.needs_input = true,
            "finishready" | "taskfinishready" => mask.finish_ready = true,
            "exited" | "agentexited" => mask.exited = true,
            "archived" | "taskarchived" => mask.archived = true,
            _ => return None,
        }
        Some(mask)
    }

    /// Parses a list of event filter names; an empty list returns `Self::all()`.
    pub fn parse_list(names: &[String]) -> Result<Self, String> {
        let non_empty: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if non_empty.is_empty() {
            return Ok(Self::all());
        }
        let mut mask = Self::none();
        for name in non_empty {
            let one = Self::parse_one(name).ok_or_else(|| {
                format!(
                    "Unknown subscription event '{name}' (expected one of: {}).",
                    Self::NAMES.join(", ")
                )
            })?;
            mask = mask.union(one);
        }
        Ok(mask)
    }

    pub fn names(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(6);
        if self.turn_end {
            out.push("turn_end");
        }
        if self.failed {
            out.push("failed");
        }
        if self.needs_input {
            out.push("needs_input");
        }
        if self.finish_ready {
            out.push("finish_ready");
        }
        if self.exited {
            out.push("exited");
        }
        if self.archived {
            out.push("archived");
        }
        out
    }
}

/// Directed follower subscription edge `(follower_pane in follower_folder) -> target_folder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowerEdge {
    pub follower_pane: String,
    pub follower_folder: String,
    pub target_folder: String,
}

/// Build the combined directed dependency graph over folder nodes
/// (`"f:<folder>"`) and pane nodes (`"p:<pane>"`) representing
/// `followers ∪ WaitGraph`:
/// - `f:<folder> -> p:<pane>` for every pane belonging to `<folder>`
/// - `p:<follower_pane> -> f:<target_folder>` and `f:<follower_folder> -> f:<target_folder>`
///   for every active follower subscription
/// - `p:<waiter> -> p:<waited>` for every active `WaitGraph` edge
///
/// Keeping `f -> p` one-directional (without `p -> f`) prevents two independent
/// panes in the same workspace from falsely looking mutually reachable when one
/// waits on the other, while still catching every cross-workspace and mixed
/// follower/wait cycle.
fn build_dependency_graph(
    existing_followers: &[FollowerEdge],
    wait_edges: &[(String, String)],
    pane_folders: &HashMap<String, String>,
    extra_pane_folders: &[(&str, &str)],
) -> HashMap<String, Vec<String>> {
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let f_node = |f: &str| format!("f:{f}");
    let p_node = |p: &str| format!("p:{p}");

    fn link_folder_to_pane(adj: &mut HashMap<String, Vec<String>>, folder: &str, pane: &str) {
        if !folder.is_empty() && !pane.is_empty() {
            adj.entry(format!("f:{folder}"))
                .or_default()
                .push(format!("p:{pane}"));
        }
    }

    for (pane, folder) in pane_folders {
        link_folder_to_pane(&mut adj, folder, pane);
    }
    for (pane, folder) in extra_pane_folders {
        link_folder_to_pane(&mut adj, folder, pane);
    }

    for edge in existing_followers {
        link_folder_to_pane(&mut adj, &edge.follower_folder, &edge.follower_pane);
        if !edge.follower_pane.is_empty() && !edge.target_folder.is_empty() {
            adj.entry(p_node(&edge.follower_pane))
                .or_default()
                .push(f_node(&edge.target_folder));
        }
        if !edge.follower_folder.is_empty() && !edge.target_folder.is_empty() {
            adj.entry(f_node(&edge.follower_folder))
                .or_default()
                .push(f_node(&edge.target_folder));
        }
    }

    for (waiter, waited) in wait_edges {
        if !waiter.is_empty() && !waited.is_empty() {
            adj.entry(p_node(waiter)).or_default().push(p_node(waited));
        }
    }

    adj
}

fn is_reachable(
    adj: &HashMap<String, Vec<String>>,
    starts: Vec<String>,
    goals: &HashSet<String>,
) -> bool {
    let mut stack = Vec::new();
    let mut visited = HashSet::new();
    for start in starts {
        if visited.insert(start.clone()) {
            stack.push(start);
        }
    }
    while let Some(node) = stack.pop() {
        if goals.contains(&node) {
            return true;
        }
        if let Some(neighbors) = adj.get(&node) {
            for next in neighbors {
                if visited.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
    }
    false
}

/// Checks whether adding subscription `(follower_pane in follower_folder) -> target_folder`
/// would create a cycle in `followers ∪ WaitGraph` (at either pane or workspace-folder
/// granularity).
///
/// - `existing_followers`: active follower subscriptions `(follower_pane, follower_folder) -> target_folder`.
/// - `wait_edges`: active `WaitGraph` edges `(waiter_pane, target_pane)`.
/// - `pane_folders`: mapping from known `pane_id -> canonical_workspace_folder`.
/// - `target_panes`: live agent panes currently running in `target_folder`.
pub fn would_create_follower_cycle(
    follower_pane: &str,
    follower_folder: &str,
    target_folder: &str,
    target_panes: &[String],
    existing_followers: &[FollowerEdge],
    wait_edges: &[(String, String)],
    pane_folders: &HashMap<String, String>,
) -> bool {
    if !follower_folder.is_empty() && follower_folder == target_folder {
        return true;
    }
    if target_panes.iter().any(|p| p == follower_pane) {
        return true;
    }

    let mut extra = Vec::with_capacity(1 + target_panes.len());
    extra.push((follower_pane, follower_folder));
    for tp in target_panes {
        extra.push((tp.as_str(), target_folder));
    }
    let adj = build_dependency_graph(existing_followers, wait_edges, pane_folders, &extra);

    // Adding edge `follower -> target` creates a cycle iff `target` can already
    // reach `follower` (`p:<follower_pane>` or `f:<follower_folder>`).
    let mut goals = HashSet::new();
    if !follower_pane.is_empty() {
        goals.insert(format!("p:{follower_pane}"));
    }
    if !follower_folder.is_empty() {
        goals.insert(format!("f:{follower_folder}"));
    }

    let mut starts = Vec::new();
    if !target_folder.is_empty() {
        starts.push(format!("f:{target_folder}"));
    }
    for tp in target_panes {
        if !tp.is_empty() {
            starts.push(format!("p:{tp}"));
        }
    }

    is_reachable(&adj, starts, &goals)
}

/// Checks whether adding `WaitGraph` edges `waiter_pane -> target_panes`
/// would create a cycle in `followers ∪ WaitGraph` (for example, when
/// `A --(follower)--> B` already exists and `B` tries to wait on `A`).
pub fn would_create_wait_cycle(
    waiter_pane: &str,
    target_panes: &[String],
    existing_followers: &[FollowerEdge],
    wait_edges: &[(String, String)],
    pane_folders: &HashMap<String, String>,
) -> bool {
    if waiter_pane.is_empty() || target_panes.is_empty() {
        return false;
    }
    if target_panes.iter().any(|p| p == waiter_pane) {
        return true;
    }

    let adj = build_dependency_graph(existing_followers, wait_edges, pane_folders, &[]);
    let mut goals = HashSet::new();
    goals.insert(format!("p:{waiter_pane}"));

    let starts: Vec<String> = target_panes
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| format!("p:{p}"))
        .collect();

    is_reachable(&adj, starts, &goals)
}

// MARK: Per-task last-turn.json persistence & clean message truncation

/// Truncate `text` cleanly on a character (preferring line/word) boundary at
/// `max_chars` characters, appending `…` when truncated.
pub fn truncate_cleanly(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if max_chars == 0 {
        return if trimmed.is_empty() {
            String::new()
        } else {
            "…".into()
        };
    }
    let Some((byte_limit, _)) = trimmed.char_indices().nth(max_chars) else {
        return trimmed.to_string();
    };
    let head = &trimmed[..byte_limit];
    // Prefer breaking at a nearby newline or space in the last ~15% of the slice.
    // Snap `min_break` forward to a UTF-8 character boundary so multi-byte
    // codepoints never panic on `head[min_break..]`.
    let mut min_break = byte_limit.saturating_sub(byte_limit / 6);
    while min_break < byte_limit && !head.is_char_boundary(min_break) {
        min_break += 1;
    }
    let cut = head[min_break..]
        .rfind('\n')
        .or_else(|| head[min_break..].rfind(' '))
        .map(|offset| min_break + offset)
        .filter(|&pos| pos > 0)
        .unwrap_or(byte_limit);
    format!("{}…", head[..cut].trim_end())
}

/// Persisted last-turn summary under `.git/impulse/tasks/<task>/last-turn.json`
/// so `get_task` (`impulse tasks show`) retains `lastMessage` and `turnEnded`
/// across app restarts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLastTurn {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    /// "finished", "failed", "interrupted", or "exited".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ended: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

fn valid_task_component(task: &str) -> bool {
    !task.is_empty()
        && task != "."
        && task != ".."
        && !task.contains('/')
        && !task.contains('\\')
        && !task.contains('\0')
}

/// Atomically write `<common_git_directory>/impulse/tasks/<task>/last-turn.json`
/// using `safe_fs::write_inside` (`0o600`).
pub fn write_last_turn(
    common_git_directory: &str,
    task: &str,
    turn: &SavedLastTurn,
) -> io::Result<()> {
    if !valid_task_component(task) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid task folder name '{task}'"),
        ));
    }
    let sanitized = SavedLastTurn {
        last_message: turn
            .last_message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .map(|m| truncate_cleanly(m, SAVED_MESSAGE_MAX_CHARS)),
        turn_ended: turn.turn_ended.clone(),
        last_tool: turn.last_tool.clone(),
        agent: turn.agent.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&sanitized)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let relative = Path::new("impulse/tasks").join(task).join("last-turn.json");
    safe_fs::write_inside(
        Path::new(common_git_directory),
        &relative,
        &bytes,
        Some(0o600),
    )
}

/// Read `<common_git_directory>/impulse/tasks/<task>/last-turn.json` via
/// `safe_fs::read_inside`, returning `None` if absent or unreadable.
pub fn read_last_turn(common_git_directory: &str, task: &str) -> Option<SavedLastTurn> {
    if !valid_task_component(task) {
        return None;
    }
    let relative = Path::new("impulse/tasks").join(task).join("last-turn.json");
    let bytes = safe_fs::read_inside(
        Path::new(common_git_directory),
        &relative,
        LAST_TURN_READ_LIMIT,
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[test]
    fn event_log_caps_at_capacity_and_tracks_dropped_cursors() {
        let mut log = AgentEventLog::with_capacity(500);
        assert!(log.is_empty());
        assert_eq!(log.latest_cursor(), 0);

        for i in 1..=510u64 {
            let mut ev = NewLifecycleEvent::new(
                if i % 2 == 0 {
                    AgentEventKind::TurnFinished
                } else {
                    AgentEventKind::TurnStarted
                },
                Some("/repo".into()),
                format!("t{}", i % 3),
                format!("/repo.worktrees/t{}", i % 3),
            );
            ev.timestamp = UNIX_EPOCH + Duration::from_secs(i);
            assert_eq!(log.push(ev), i);
        }

        assert_eq!(log.len(), 500);
        assert_eq!(log.oldest_cursor(), Some(11));
        assert_eq!(log.latest_cursor(), 510);

        // Cursor 0 receives all retained events without flagging dropped_older.
        let initial = log.poll(0, &EventFilter::default());
        assert_eq!(initial.cursor, 510);
        assert!(!initial.dropped_older);
        assert_eq!(initial.events.len(), 500);
        assert_eq!(initial.events[0].cursor, 11);

        // Cursor 5 fell off the back of the ring buffer -> dropped_older = true.
        let dropped = log.poll(5, &EventFilter::default());
        assert!(dropped.dropped_older);
        assert_eq!(dropped.events.len(), 500);

        // Cursor 10 -> next expected is 11, which is still retained -> dropped_older = false!
        let exact_boundary = log.poll(10, &EventFilter::default());
        assert!(!exact_boundary.dropped_older);
        assert_eq!(exact_boundary.events.len(), 500);

        // Filter by task + event kind since cursor 505.
        let mut filter = EventFilter {
            repository: Some("/repo".into()),
            ..Default::default()
        };
        filter.tasks.insert("t0".into());
        filter.kinds.insert(AgentEventKind::TurnFinished);
        let slice = log.poll(505, &filter);
        assert_eq!(slice.cursor, 510);
        assert_eq!(slice.events.len(), 1);
        assert_eq!(slice.events[0].cursor, 510);
        assert_eq!(slice.events[0].task, "t0");
    }

    #[test]
    fn event_kinds_and_follower_masks_parse_flexibly() {
        for kind in AgentEventKind::ALL {
            assert_eq!(AgentEventKind::parse(kind.as_str()), Some(kind));
            // Round-trip serde in both snake_case and PascalCase alias.
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(serde_json::from_str::<AgentEventKind>(&json).unwrap(), kind);
        }
        assert_eq!(
            serde_json::from_str::<AgentEventKind>("\"TurnFinished\"").unwrap(),
            AgentEventKind::TurnFinished
        );
        assert_eq!(
            serde_json::from_str::<AgentEventKind>("\"NeedsInput\"").unwrap(),
            AgentEventKind::NeedsInput
        );
        assert!(AgentEventKind::parse("bogus_event").is_none());

        assert_eq!(
            FollowerEventMask::parse_list(&[]),
            Ok(FollowerEventMask::all())
        );
        let custom = FollowerEventMask::parse_list(&[
            "turn_end".into(),
            "needs_input".into(),
            "finish_ready".into(),
        ])
        .unwrap();
        assert!(custom.turn_end && custom.needs_input && custom.finish_ready);
        assert!(!custom.failed && !custom.exited && !custom.archived);
        assert_eq!(
            custom.names(),
            vec!["turn_end", "needs_input", "finish_ready"]
        );
        let trimmed =
            custom.without(FollowerEventMask::parse_list(&["needs_input".into()]).unwrap());
        assert_eq!(trimmed.names(), vec!["turn_end", "finish_ready"]);
        assert!(FollowerEventMask::parse_list(&["unknown".into()]).is_err());
    }

    #[test]
    fn follower_dag_rejects_direct_transitive_and_wait_graph_cycles() {
        let mut pane_folders = HashMap::new();
        pane_folders.insert("p_main".to_string(), "/repo".to_string());
        pane_folders.insert("p_t1".to_string(), "/repo.worktrees/t1".to_string());
        pane_folders.insert("p_t2".to_string(), "/repo.worktrees/t2".to_string());
        pane_folders.insert("p_t3".to_string(), "/repo.worktrees/t3".to_string());

        // Self-follow (same workspace or same pane) is rejected.
        assert!(would_create_follower_cycle(
            "p_t1",
            "/repo.worktrees/t1",
            "/repo.worktrees/t1",
            &["p_t1".into()],
            &[],
            &[],
            &pane_folders,
        ));

        // Parent `p_main` follows `t1`: allowed.
        assert!(!would_create_follower_cycle(
            "p_main",
            "/repo",
            "/repo.worktrees/t1",
            &["p_t1".into()],
            &[],
            &[],
            &pane_folders,
        ));

        let existing = vec![FollowerEdge {
            follower_pane: "p_main".into(),
            follower_folder: "/repo".into(),
            target_folder: "/repo.worktrees/t1".into(),
        }];

        // Direct 2-cycle: `p_t1` trying to subscribe back to `/repo` is rejected.
        assert!(would_create_follower_cycle(
            "p_t1",
            "/repo.worktrees/t1",
            "/repo",
            &["p_main".into()],
            &existing,
            &[],
            &pane_folders,
        ));

        // Sibling follow `t1 -> t2` is acyclic and allowed.
        assert!(!would_create_follower_cycle(
            "p_t1",
            "/repo.worktrees/t1",
            "/repo.worktrees/t2",
            &["p_t2".into()],
            &existing,
            &[],
            &pane_folders,
        ));

        // Mixed 3-hop cycle across `followers ∪ WaitGraph`:
        // `main -> t1` (follower), `t1 -> t2` (follower), and `p_t2 -> p_t3` (WaitGraph).
        // Now `p_t3` subscribing to `/repo` (`t3 -> main`) would close `main -> t1 -> t2 -> t3 -> main`!
        let mut chain = existing.clone();
        chain.push(FollowerEdge {
            follower_pane: "p_t1".into(),
            follower_folder: "/repo.worktrees/t1".into(),
            target_folder: "/repo.worktrees/t2".into(),
        });
        let wait_edges = vec![("p_t2".to_string(), "p_t3".to_string())];
        assert!(would_create_follower_cycle(
            "p_t3",
            "/repo.worktrees/t3",
            "/repo",
            &["p_main".into()],
            &chain,
            &wait_edges,
            &pane_folders,
        ));
    }

    #[test]
    fn wait_dag_rejects_cycles_across_followers_and_allows_same_workspace_wait() {
        let mut pane_folders = HashMap::new();
        pane_folders.insert("p_main".to_string(), "/repo".to_string());
        pane_folders.insert("p_main_2".to_string(), "/repo".to_string());
        pane_folders.insert("p_t1".to_string(), "/repo.worktrees/t1".to_string());
        pane_folders.insert("p_t2".to_string(), "/repo.worktrees/t2".to_string());

        let followers = vec![FollowerEdge {
            follower_pane: "p_main".into(),
            follower_folder: "/repo".into(),
            target_folder: "/repo.worktrees/t1".into(),
        }];

        // Parent `p_main` waiting on child `p_t1` (same direction as follower) is allowed.
        assert!(!would_create_wait_cycle(
            "p_main",
            &["p_t1".into()],
            &followers,
            &[],
            &pane_folders,
        ));

        // Child `p_t1` waiting on parent `p_main` closes `p_main --(follower)--> t1 --(wait)--> p_main`.
        assert!(would_create_wait_cycle(
            "p_t1",
            &["p_main".into()],
            &followers,
            &[],
            &pane_folders,
        ));

        // Two distinct agents in the same workspace can wait on each other without a false cycle.
        assert!(!would_create_wait_cycle(
            "p_main",
            &["p_main_2".into()],
            &followers,
            &[],
            &pane_folders,
        ));

        // Transitive 3-hop cycle: `p_main --(follower)--> t1`, `p_t1 --(wait)--> p_t2`,
        // now `p_t2` waiting on `p_main` must be rejected.
        let wait_edges = vec![("p_t1".to_string(), "p_t2".to_string())];
        assert!(would_create_wait_cycle(
            "p_t2",
            &["p_main".into()],
            &followers,
            &wait_edges,
            &pane_folders,
        ));
    }

    #[test]
    fn poll_flags_dropped_older_and_resets_after_restart_cursor() {
        let mut log = AgentEventLog::with_capacity(500);
        // Empty fresh log polled with stale cursor from before restart.
        let empty_stale = log.poll(42, &EventFilter::default());
        assert_eq!(empty_stale.cursor, 0);
        assert!(empty_stale.dropped_older);
        assert!(empty_stale.events.is_empty());

        // New events arrive after restart (cursors 1, 2); stale cursor 42 > 2
        // still flags dropped_older and returns all retained matching events.
        log.push(NewLifecycleEvent::new(
            AgentEventKind::TurnStarted,
            Some("/repo".into()),
            "t1",
            "/repo.worktrees/t1",
        ));
        log.push(NewLifecycleEvent::new(
            AgentEventKind::TurnFinished,
            Some("/repo".into()),
            "t1",
            "/repo.worktrees/t1",
        ));
        let stale = log.poll(42, &EventFilter::default());
        assert_eq!(stale.cursor, 2);
        assert!(stale.dropped_older);
        assert_eq!(stale.events.len(), 2);
        assert_eq!(stale.events[0].cursor, 1);
        assert_eq!(stale.events[1].cursor, 2);

        // Once the caller advances to cursor 2, polling again is clean.
        let caught_up = log.poll(2, &EventFilter::default());
        assert_eq!(caught_up.cursor, 2);
        assert!(!caught_up.dropped_older);
        assert!(caught_up.events.is_empty());
    }

    #[test]
    fn last_turn_persists_atomically_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let common = format!("{}/.git", dir.path().display());
        std::fs::create_dir(&common).unwrap();

        let saved = SavedLastTurn {
            last_message: Some("Implemented the parser and unit tests.".into()),
            turn_ended: Some("finished".into()),
            last_tool: Some("Bash".into()),
            agent: Some("Claude Code".into()),
        };
        write_last_turn(&common, "fix-parser", &saved).unwrap();
        assert_eq!(read_last_turn(&common, "fix-parser"), Some(saved));
        assert_eq!(read_last_turn(&common, "missing"), None);

        // Path traversal task names are rejected.
        assert!(write_last_turn(&common, "../escape", &SavedLastTurn::default()).is_err());
        assert!(write_last_turn(&common, "a/b", &SavedLastTurn::default()).is_err());
        assert_eq!(read_last_turn(&common, "../escape"), None);
    }

    #[test]
    fn truncate_cleanly_preserves_utf8_and_word_boundaries() {
        assert_eq!(truncate_cleanly("short message", 100), "short message");
        assert_eq!(truncate_cleanly("", 0), "");
        assert_eq!(truncate_cleanly("non-empty", 0), "…");
        let long = format!("{} {}", "alpha".repeat(10), "beta".repeat(10));
        let cut = truncate_cleanly(&long, 55);
        assert!(cut.ends_with('…'));
        assert!(cut.chars().count() <= 56);

        // Multi-byte 4-byte emoji and 3-byte punctuation (`—`, `…`, `→`) never
        // slice mid-codepoint regardless of `max_chars`.
        assert_eq!(
            truncate_cleanly(&"😀".repeat(6), 5),
            format!("{}…", "😀".repeat(5))
        );
        let emojis = "😀".repeat(20);
        for limit in 0..=25 {
            let out = truncate_cleanly(&emojis, limit);
            if limit < 20 {
                assert!(out.ends_with('…'));
                assert!(out.chars().count() <= limit + 1);
            } else {
                assert_eq!(out, emojis);
            }
        }
        let mixed = "a—b…c→d ".repeat(50);
        for limit in 0..=60 {
            let out = truncate_cleanly(&mixed, limit);
            assert!(out.ends_with('…'));
            assert!(out.chars().count() <= limit + 1);
        }
    }
}
