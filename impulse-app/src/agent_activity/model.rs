//! Pure data models, multi-hunk `ListState` diffing, relative-age scheduling,
//! `SavedReply` hydration, and hierarchical fleet topology ordering for the
//! Mission Control Agent Activity view.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::{EntityId, SharedString, WeakEntity};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::task_messages::SavedReply;

use crate::agent_messages::{ActivityMessage, ActivityWait, MessageDeliveryStatus};
use crate::agent_requests::{FinishReadyItem, PendingRequestSummary};
use crate::task_finish::TaskFinishView;
use crate::terminal_view::TerminalView;

/// Logical sections in Mission Control, in top-to-bottom display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SectionKind {
    NeedsYou,
    Agents,
    Waits,
    Subagents,
    Messages,
}

/// Interactive header filter pill selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActivityFilter {
    #[default]
    All,
    NeedsYou,
    Agents,
    Waits,
    Subagents,
    Messages,
}

impl ActivityFilter {
    pub(crate) fn includes(self, section: SectionKind) -> bool {
        match self {
            Self::All => true,
            Self::NeedsYou => section == SectionKind::NeedsYou,
            Self::Agents => section == SectionKind::Agents,
            Self::Waits => section == SectionKind::Waits,
            Self::Subagents => section == SectionKind::Subagents,
            Self::Messages => section == SectionKind::Messages,
        }
    }

    /// Clicking an already-active section pill returns to `All`.
    pub(crate) fn toggle(self, clicked: Self) -> Self {
        if clicked == Self::All || self == clicked {
            Self::All
        } else {
            clicked
        }
    }

    /// Quick keyboard filter mapping (`1`..=`5`, and `0` for `All`).
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "0" => Some(Self::All),
            "1" => Some(Self::NeedsYou),
            "2" => Some(Self::Agents),
            "3" => Some(Self::Waits),
            "4" => Some(Self::Subagents),
            "5" => Some(Self::Messages),
            _ => None,
        }
    }
}

/// Scope filter when workspaces from multiple repositories are open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepoScope {
    #[default]
    AllWorkspaces,
    CurrentRepo,
}

impl RepoScope {
    pub(crate) fn toggle(self) -> Self {
        match self {
            Self::AllWorkspaces => Self::CurrentRepo,
            Self::CurrentRepo => Self::AllWorkspaces,
        }
    }
}

/// Stable domain identity of an actionable row (used both for GPUI element IDs
/// without positional `idx: usize` cache-busting and for keyboard selection).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowKey {
    PendingRequest(u64),
    PendingFinish(EntityId),
    NeedsInput(EntityId),
    HeldDraft(EntityId),
    FleetAgent(EntityId),
    Wait(u64),
    Subagent(EntityId, String),
    Message(String),
}

impl RowKey {
    pub(crate) fn element_id(&self, prefix: &str) -> SharedString {
        let s = match self {
            Self::PendingRequest(id) => format!("{prefix}-req-{id}"),
            Self::PendingFinish(id) => format!("{prefix}-fin-{id:?}"),
            Self::NeedsInput(id) => format!("{prefix}-inp-{id:?}"),
            Self::HeldDraft(id) => format!("{prefix}-held-{id:?}"),
            Self::FleetAgent(id) => format!("{prefix}-agt-{id:?}"),
            Self::Wait(id) => format!("{prefix}-wait-{id}"),
            Self::Subagent(parent, sub) => format!("{prefix}-sub-{parent:?}-{sub}"),
            Self::Message(key) => format!("{prefix}-msg-{key}"),
        };
        SharedString::from(s)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HeaderCounts {
    pub needs_you: usize,
    pub agents: usize,
    pub working_agents: usize,
    pub waits: usize,
    pub running_subagents: usize,
    pub finished_subagents: usize,
    pub messages: usize,
    pub repo_count: usize,
    pub current_repo_label: Option<SharedString>,
}

#[derive(Clone)]
pub(crate) struct CachedFinishItem {
    pub view: WeakEntity<TaskFinishView>,
    pub view_id: EntityId,
    pub workspace_id: u64,
    pub task_name: String,
    pub repository: String,
    pub requester: Option<String>,
    pub one_click_label: Option<&'static str>,
    pub detail: String,
    pub needs_landing_choice: bool,
    pub failed: bool,
}

impl From<FinishReadyItem> for CachedFinishItem {
    fn from(item: FinishReadyItem) -> Self {
        let view_id = item.view.entity_id();
        Self {
            view: item.view.downgrade(),
            view_id,
            workspace_id: item.info.workspace_id,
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

impl PartialEq for CachedFinishItem {
    fn eq(&self, other: &Self) -> bool {
        self.view_id == other.view_id
            && self.workspace_id == other.workspace_id
            && self.task_name == other.task_name
            && self.repository == other.repository
            && self.requester == other.requester
            && self.one_click_label == other.one_click_label
            && self.detail == other.detail
            && self.needs_landing_choice == other.needs_landing_choice
            && self.failed == other.failed
    }
}

/// Top-level agent blocked on user input in its TUI (`AgentState::NeedsInput`).
#[derive(Clone)]
pub(crate) struct NeedsInputEntry {
    pub terminal: WeakEntity<TerminalView>,
    pub terminal_id: EntityId,
    pub pane_id: String,
    pub workspace_root: PathBuf,
    pub trusted: bool,
    pub workspace_name: String,
    pub agent_name: String,
    pub requested_tool: Option<String>,
    pub status_message: Option<String>,
    pub turn_count: usize,
    pub since: Instant,
}

impl PartialEq for NeedsInputEntry {
    fn eq(&self, other: &Self) -> bool {
        self.terminal_id == other.terminal_id
            && self.pane_id == other.pane_id
            && self.workspace_root == other.workspace_root
            && self.trusted == other.trusted
            && self.workspace_name == other.workspace_name
            && self.agent_name == other.agent_name
            && self.requested_tool == other.requested_tool
            && self.status_message == other.status_message
            && self.turn_count == other.turn_count
            && self.since == other.since
    }
}

/// Target terminal holding queued inter-agent message(s) while a user draft is open.
#[derive(Clone)]
pub(crate) struct HeldDraftEntry {
    pub terminal: WeakEntity<TerminalView>,
    pub terminal_id: EntityId,
    pub pane_id: String,
    pub workspace_root: PathBuf,
    pub trusted: bool,
    pub workspace_name: String,
    pub agent_name: String,
    pub sender_label: String,
}

impl PartialEq for HeldDraftEntry {
    fn eq(&self, other: &Self) -> bool {
        self.terminal_id == other.terminal_id
            && self.pane_id == other.pane_id
            && self.workspace_root == other.workspace_root
            && self.trusted == other.trusted
            && self.workspace_name == other.workspace_name
            && self.agent_name == other.agent_name
            && self.sender_label == other.sender_label
    }
}

/// Live top-level agent in the "Active Agents & Tasks" fleet topology.
#[derive(Clone)]
pub(crate) struct FleetAgentEntry {
    pub terminal: WeakEntity<TerminalView>,
    pub terminal_id: EntityId,
    pub pane_id: String,
    pub workspace_id: u64,
    pub workspace_root: PathBuf,
    pub trusted: bool,
    pub workspace_name: String,
    pub branch: String,
    pub is_task: bool,
    pub is_coordinator: bool,
    pub depth: usize,
    pub parent_label: Option<String>,
    pub agent_name: String,
    pub state: AgentState,
    pub since: Instant,
    pub status_message: Option<String>,
    pub last_tool: Option<String>,
    pub requested_tool: Option<String>,
    pub last_turn_message: Option<String>,
    pub turn_ended: Option<&'static str>,
    pub running_subagents: usize,
    pub total_subagents: usize,
    pub turn_count: usize,
    pub diff_stat: Option<(usize, usize)>,
    pub task_brief: Option<String>,
    pub overlap_files_count: usize,
    pub overlap_tooltip: SharedString,
    pub ports_chip: Option<String>,
    pub ports_tooltip: SharedString,
    pub lsp_errors: usize,
}

impl PartialEq for FleetAgentEntry {
    fn eq(&self, other: &Self) -> bool {
        self.terminal_id == other.terminal_id
            && self.pane_id == other.pane_id
            && self.workspace_id == other.workspace_id
            && self.workspace_root == other.workspace_root
            && self.trusted == other.trusted
            && self.workspace_name == other.workspace_name
            && self.branch == other.branch
            && self.is_task == other.is_task
            && self.is_coordinator == other.is_coordinator
            && self.depth == other.depth
            && self.parent_label == other.parent_label
            && self.agent_name == other.agent_name
            && self.state == other.state
            && self.since == other.since
            && self.status_message == other.status_message
            && self.last_tool == other.last_tool
            && self.requested_tool == other.requested_tool
            && self.last_turn_message == other.last_turn_message
            && self.turn_ended == other.turn_ended
            && self.running_subagents == other.running_subagents
            && self.total_subagents == other.total_subagents
            && self.turn_count == other.turn_count
            && self.diff_stat == other.diff_stat
            && self.task_brief == other.task_brief
            && self.overlap_files_count == other.overlap_files_count
            && self.overlap_tooltip == other.overlap_tooltip
            && self.ports_chip == other.ports_chip
            && self.ports_tooltip == other.ports_tooltip
            && self.lsp_errors == other.lsp_errors
    }
}

#[derive(Clone)]
pub(crate) struct SubagentEntry {
    pub parent_terminal: WeakEntity<TerminalView>,
    pub parent_id: EntityId,
    pub parent_pane_id: String,
    pub parent_workspace_root: PathBuf,
    pub parent_trusted: bool,
    pub subagent_id: String,
    pub parent_agent: String,
    pub workspace_name: String,
    pub label: String,
    pub role: String,
    pub last_tool: Option<String>,
    pub running: bool,
    pub started: Instant,
    pub finished: Option<Instant>,
    pub worktree: Option<String>,
    pub worktree_exists: bool,
    pub isolated: bool,
    pub awaits_report: bool,
    pub edits_shared_checkout: bool,
    pub result: Option<String>,
}

impl PartialEq for SubagentEntry {
    fn eq(&self, other: &Self) -> bool {
        self.parent_id == other.parent_id
            && self.parent_pane_id == other.parent_pane_id
            && self.parent_workspace_root == other.parent_workspace_root
            && self.parent_trusted == other.parent_trusted
            && self.subagent_id == other.subagent_id
            && self.parent_agent == other.parent_agent
            && self.workspace_name == other.workspace_name
            && self.label == other.label
            && self.role == other.role
            && self.last_tool == other.last_tool
            && self.running == other.running
            && self.started == other.started
            && self.finished == other.finished
            && self.worktree == other.worktree
            && self.worktree_exists == other.worktree_exists
            && self.isolated == other.isolated
            && self.awaits_report == other.awaits_report
            && self.edits_shared_checkout == other.edits_shared_checkout
            && self.result == other.result
    }
}

/// Live or hydrated (`SavedReply`) inter-agent message card entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessageEntry {
    /// Unique stable key across both live `Mailbox` messages and historical `SavedReply`s.
    pub key: String,
    pub id: String,
    pub sender_pane: String,
    pub sender_folder: Option<String>,
    pub sender_label: String,
    pub target_pane: String,
    pub target_folder: Option<String>,
    pub target_label: String,
    pub target_agent: String,
    pub body_preview: String,
    pub full_body: String,
    pub reply_preview: Option<String>,
    pub full_reply: Option<String>,
    pub status: MessageDeliveryStatus,
    pub waiting_for: Option<String>,
    pub is_note: bool,
    pub is_historical: bool,
    pub sent: SystemTime,
}

/// Virtualized row in `ActivityContent::list`.
///
/// Crucially, NO variant stores a positional `idx: usize`! Prepending a new
/// message or subagent leaves all historical rows bit-for-bit equal under
/// `PartialEq`, allowing `ListState::splice` to preserve their measured heights.
#[derive(Clone, PartialEq)]
pub(crate) enum ActivityRow {
    TopSpacer,
    SectionHeader {
        section: SectionKind,
        title: &'static str,
        glyph: &'static str,
        badge_text: SharedString,
        collapsed: bool,
        is_last_section: bool,
    },
    Empty {
        section: SectionKind,
        message: &'static str,
        is_last_section: bool,
    },
    PendingRequest {
        req: PendingRequestSummary,
        age: SharedString,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    PendingFinish {
        finish: CachedFinishItem,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    NeedsInput {
        entry: NeedsInputEntry,
        age: SharedString,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    HeldDraft {
        entry: HeldDraftEntry,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    FleetRepoHeader {
        repo_key: String,
        repo_name: String,
        agent_count: usize,
        task_count: usize,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    FleetAgent {
        entry: FleetAgentEntry,
        state_age: SharedString,
        selected: bool,
        steering: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    Wait {
        wait: ActivityWait,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    Subagent {
        entry: SubagentEntry,
        duration_label: SharedString,
        expanded: bool,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
    Message {
        msg: MessageEntry,
        age: SharedString,
        expanded: bool,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    },
}

impl ActivityRow {
    pub(crate) fn row_key(&self) -> Option<RowKey> {
        match self {
            Self::PendingRequest { req, .. } => Some(RowKey::PendingRequest(req.id)),
            Self::PendingFinish { finish, .. } => Some(RowKey::PendingFinish(finish.view_id)),
            Self::NeedsInput { entry, .. } => Some(RowKey::NeedsInput(entry.terminal_id)),
            Self::HeldDraft { entry, .. } => Some(RowKey::HeldDraft(entry.terminal_id)),
            Self::FleetAgent { entry, .. } => Some(RowKey::FleetAgent(entry.terminal_id)),
            Self::Wait { wait, .. } => Some(RowKey::Wait(wait.wait_id)),
            Self::Subagent { entry, .. } => {
                Some(RowKey::Subagent(entry.parent_id, entry.subagent_id.clone()))
            }
            Self::Message { msg, .. } => Some(RowKey::Message(msg.key.clone())),
            Self::TopSpacer
            | Self::SectionHeader { .. }
            | Self::Empty { .. }
            | Self::FleetRepoHeader { .. } => None,
        }
    }
}

// MARK: Pure fleet topology ordering

/// Pure description of an open workspace with live top-level agent(s), for
/// hierarchical Repository → Main Checkout Coordinator → Child Task Worktree
/// ordering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopologyNode {
    pub canonical_root: String,
    pub workspace_name: String,
    pub is_task: bool,
    pub requested_from: Option<String>,
}

/// Placed node in a repository's fleet tree: `(input_index, depth, is_coordinator, parent_label)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacedTopologyNode {
    pub index: usize,
    pub depth: usize,
    pub is_coordinator: bool,
    pub parent_label: Option<String>,
}

/// Orders workspaces within a single repository so Main Checkout Coordinators
/// come first (`depth = 0`), followed in DFS tree order by Child Task Worktrees
/// whose `TaskRecord.requested_from` points to them (`depth = 1`, or `depth >= 2`
/// for task-spawned child tasks), followed by standalone tasks whose parent
/// workspace has no live agent. Safe against arbitrary `requested_from` cycles.
pub(crate) fn order_repo_topology(
    nodes: &[TopologyNode],
    known_workspace_names: &HashMap<String, String>,
) -> Vec<PlacedTopologyNode> {
    if nodes.is_empty() {
        return Vec::new();
    }

    // Map canonical workspace path -> indices in `nodes` (usually 1 workspace per path).
    let mut path_to_first_idx: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        path_to_first_idx
            .entry(n.canonical_root.as_str())
            .or_insert(i);
    }

    // Main checkout workspace index (if any live agent runs in `!is_task`).
    let main_idx = nodes.iter().position(|n| !n.is_task);

    // Resolve each node's parent index among `nodes`:
    // 1. Explicit `requested_from` matching another live node (not self).
    // 2. Otherwise, if `is_task` and a live main checkout exists, attach under main checkout!
    let mut parent_of: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        let resolved_parent = node
            .requested_from
            .as_deref()
            .and_then(|req| path_to_first_idx.get(req).copied())
            .filter(|&p| p != i)
            .or_else(|| {
                if node.is_task {
                    main_idx.filter(|&m| m != i)
                } else {
                    None
                }
            });
        parent_of[i] = resolved_parent;
    }

    // Break any cycle in `parent_of` before building `children_of`.
    for start in 0..nodes.len() {
        let mut seen = HashSet::new();
        seen.insert(start);
        let mut cur = start;
        while let Some(p) = parent_of[cur] {
            if !seen.insert(p) {
                // Break cycle edge at `cur`.
                parent_of[cur] = None;
                break;
            }
            cur = p;
        }
    }

    for (child, parent) in parent_of.iter().enumerate() {
        if let Some(p) = *parent {
            children_of[p].push(child);
        }
    }

    // Roots: main checkouts first, then tasks with no live parent, preserving input order.
    let mut roots: Vec<usize> = (0..nodes.len())
        .filter(|&i| parent_of[i].is_none())
        .collect();
    roots.sort_by_key(|&i| (nodes[i].is_task, i));

    let mut out = Vec::with_capacity(nodes.len());
    let mut visited = vec![false; nodes.len()];

    fn visit(
        idx: usize,
        depth: usize,
        nodes: &[TopologyNode],
        children_of: &[Vec<usize>],
        known_names: &HashMap<String, String>,
        visited: &mut [bool],
        out: &mut Vec<PlacedTopologyNode>,
    ) {
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let node = &nodes[idx];
        let has_children = !children_of[idx].is_empty();
        let is_coordinator = !node.is_task && has_children;
        let parent_label = if depth == 0 {
            node.requested_from.as_deref().and_then(|req| {
                if req == node.canonical_root {
                    None
                } else {
                    known_names.get(req).cloned().or_else(|| {
                        std::path::Path::new(req)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                    })
                }
            })
        } else {
            None
        };
        out.push(PlacedTopologyNode {
            index: idx,
            depth,
            is_coordinator,
            parent_label,
        });
        for &child in &children_of[idx] {
            visit(
                child,
                depth + 1,
                nodes,
                children_of,
                known_names,
                visited,
                out,
            );
        }
    }

    for root in roots {
        visit(
            root,
            0,
            nodes,
            &children_of,
            known_workspace_names,
            &mut visited,
            &mut out,
        );
    }
    // Safety net in case any component remained unvisited.
    for idx in 0..nodes.len() {
        if !visited[idx] {
            visit(
                idx,
                0,
                nodes,
                &children_of,
                known_workspace_names,
                &mut visited,
                &mut out,
            );
        }
    }
    out
}

// MARK: Brief & message preview / SavedReply hydration

/// Remove a redundant leading `"Goal: "` prefix (case-insensitive) for display.
pub(crate) fn clean_task_brief(brief: &str) -> Option<&str> {
    let trimmed = brief.trim();
    let stripped = if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("goal:"))
        && (trimmed.len() == 5 || trimmed[5..].starts_with(|c: char| c.is_whitespace()))
    {
        trimmed[5..].trim_start()
    } else {
        trimmed
    };
    (!stripped.is_empty()).then_some(stripped)
}

/// Single-line compact preview matching `agent_messages::compact_preview`.
pub(crate) fn compact_preview(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        let has_any = text.lines().any(|l| !l.trim().is_empty());
        return if has_any { "…".into() } else { String::new() };
    }
    let mut out = String::with_capacity(max_chars.min(text.len()));
    let mut count = 0usize;
    let mut need_space = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if need_space {
            if count == max_chars {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
        }
        need_space = true;
        for ch in line.chars() {
            if count == max_chars {
                out.push('…');
                return out;
            }
            out.push(ch);
            count += 1;
        }
    }
    out
}

/// Combines live `Mailbox` `ActivityMessage`s with historical answered
/// `SavedReply` records from `.git/impulse/replies.json`.
///
/// - When a `SavedReply` matches a live `ActivityMessage` (same `id`, Unix-second
///   `sent` timestamp, and `compact_preview(&saved.body, 180)`), it is NOT
///   duplicated; instead its full un-truncated `body` and `reply` text enrich
///   the live `MessageEntry` for inline expansion!
/// - Historical `SavedReply`s from prior app sessions are appended and sorted
///   newest-first alongside live messages.
pub(crate) fn hydrate_messages(
    live: &[ActivityMessage],
    saved: &[SavedReply],
    folder_labels: &HashMap<String, String>,
) -> Vec<MessageEntry> {
    let mut entries: Vec<MessageEntry> = live
        .iter()
        .map(|m| MessageEntry {
            key: format!("live:{}", m.id),
            id: m.id.clone(),
            sender_pane: m.sender_pane.clone(),
            sender_folder: None,
            sender_label: m.sender_label.clone(),
            target_pane: m.target_pane.clone(),
            target_folder: None,
            target_label: m.target_label.clone(),
            target_agent: m.target_agent.clone(),
            body_preview: m.body_preview.clone(),
            full_body: m.body.clone(),
            reply_preview: m.reply_preview.clone(),
            full_reply: m.reply.clone(),
            status: m.status.clone(),
            waiting_for: m.waiting_for.clone(),
            is_note: m.is_note,
            is_historical: false,
            sent: m.sent,
        })
        .collect();

    let mut seen_saved_keys: HashSet<(String, u64, String, String)> = HashSet::new();

    for reply in saved {
        let dedup_tuple = (
            reply.id.clone(),
            reply.sent,
            reply.sender_root.clone(),
            reply.target_folder.clone(),
        );
        if !seen_saved_keys.insert(dedup_tuple) {
            continue;
        }

        let preview = compact_preview(&reply.body, 180);
        let described_reply = reply.reply.describe(&reply.agent);
        let trimmed_reply_preview = {
            let t = compact_preview(&described_reply, 180);
            (!t.is_empty()).then_some(t)
        };
        let full_reply = (!described_reply.trim().is_empty()).then_some(described_reply);

        // Check whether this SavedReply corresponds to a live in-memory message
        // from the current run (remembering that `m1`, `m2` restart after app relaunch!).
        if let Some(live_entry) = entries.iter_mut().find(|e| {
            !e.is_historical
                && e.id == reply.id
                && e.sent
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    == reply.sent
                && e.body_preview == preview
        }) {
            live_entry.full_body = reply.body.clone();
            if full_reply.is_some() {
                live_entry.full_reply = full_reply;
            }
            live_entry.sender_folder =
                (!reply.sender_root.is_empty()).then(|| reply.sender_root.clone());
            live_entry.target_folder =
                (!reply.target_folder.is_empty()).then(|| reply.target_folder.clone());
            continue;
        }

        let sender_label = folder_labels
            .get(&reply.sender_root)
            .cloned()
            .filter(|_| reply.sender_label.is_empty())
            .unwrap_or_else(|| {
                if !reply.sender_label.is_empty() {
                    reply.sender_label.clone()
                } else if let Some(name) = folder_labels.get(&reply.sender_root) {
                    name.clone()
                } else {
                    "Impulse".into()
                }
            });

        let target_label = if let Some(live_label) = folder_labels.get(&reply.target_folder) {
            if reply.agent.is_empty() || live_label.contains(&reply.agent) {
                live_label.clone()
            } else {
                format!("{live_label} ({})", reply.agent)
            }
        } else if !reply.target_name.is_empty() {
            if reply.agent.is_empty() {
                reply.target_name.clone()
            } else {
                format!("{} ({})", reply.target_name, reply.agent)
            }
        } else if !reply.agent.is_empty() {
            reply.agent.clone()
        } else {
            "Agent".into()
        };

        let sent = UNIX_EPOCH + Duration::from_secs(reply.sent);
        let key = format!(
            "saved:{}:{}:{}:{}",
            reply.sent, reply.id, reply.sender_root, reply.target_folder
        );
        entries.push(MessageEntry {
            key,
            id: reply.id.clone(),
            sender_pane: String::new(),
            sender_folder: (!reply.sender_root.is_empty()).then(|| reply.sender_root.clone()),
            sender_label,
            target_pane: String::new(),
            target_folder: (!reply.target_folder.is_empty()).then(|| reply.target_folder.clone()),
            target_label,
            target_agent: reply.agent.clone(),
            body_preview: preview,
            full_body: reply.body.clone(),
            reply_preview: trimmed_reply_preview,
            full_reply,
            status: MessageDeliveryStatus::Replied,
            waiting_for: None,
            is_note: false,
            is_historical: true,
            sent,
        });
    }

    // Keep newest-first chronological order; ties preserve live-before-saved stability.
    entries.sort_by_key(|a| std::cmp::Reverse(a.sent));
    entries
}

// MARK: Multi-hunk ListState diffing

/// Maximum DP cell budget for exact LCS hunk extraction before falling back to
/// linear resync / index-wise matching.
const MAX_LCS_CELLS: usize = 65_536;

/// Computes minimal non-overlapping `(old_range, new_count)` hunks transforming
/// `old` into `new`, sorted in ascending `old_range.start` order.
///
/// Applying these hunks **in reverse order** (`for (range, count) in hunks.into_iter().rev()`)
/// via `ListState::splice(range, count)` leaves every unchanged row in between
/// (and in any unchanged suffix) measured and cached!
pub(crate) fn diff_hunks<T: PartialEq>(old: &[T], new: &[T]) -> Vec<(Range<usize>, usize)> {
    let mut hunks = Vec::new();
    diff_slice(old, new, 0, &mut hunks);
    hunks
}

/// Computes the new row index corresponding to `old_top_ix` after applying
/// `hunks` (accounting for insertions/deletions in hunks strictly before
/// `old_top_ix`, clamping within any replacement hunk containing `old_top_ix`,
/// and clamping within `new_len`).
pub(crate) fn adjusted_scroll_top_index(
    old_top_ix: usize,
    new_len: usize,
    hunks: &[(Range<usize>, usize)],
) -> usize {
    if new_len == 0 {
        return 0;
    }
    let delta_before: isize = hunks
        .iter()
        .filter(|(r, _)| r.end <= old_top_ix)
        .map(|(r, new_count)| *new_count as isize - r.len() as isize)
        .sum();
    let shifted = if let Some((r, new_count)) = hunks.iter().find(|(r, _)| r.contains(&old_top_ix))
    {
        let within = (old_top_ix - r.start).min(new_count.saturating_sub(1));
        r.start as isize + delta_before + within as isize
    } else {
        old_top_ix as isize + delta_before
    };
    let clamped = shifted.max(0) as usize;
    clamped.min(new_len - 1)
}

fn diff_slice<T: PartialEq>(
    old: &[T],
    new: &[T],
    old_offset: usize,
    out: &mut Vec<(Range<usize>, usize)>,
) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return;
    }
    let old_rem = &old[prefix..];
    let new_rem = &new[prefix..];
    let suffix = old_rem
        .iter()
        .rev()
        .zip(new_rem.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let old_mid = &old_rem[..old_rem.len() - suffix];
    let new_mid = &new_rem[..new_rem.len() - suffix];
    let base = old_offset + prefix;

    if old_mid.is_empty() || new_mid.is_empty() {
        out.push((base..base + old_mid.len(), new_mid.len()));
        return;
    }

    let n = old_mid.len();
    let m = new_mid.len();

    // Fast path for equal-length updates (e.g. multiple distant rows rolling
    // over relative timestamps on the same AgeTick across 500+ rows!).
    if n == m {
        let direct_matches = old_mid.iter().zip(new_mid).filter(|(a, b)| a == b).count();
        if direct_matches * 2 >= n || n * m > MAX_LCS_CELLS {
            emit_equal_len_hunks(old_mid, new_mid, base, out);
            return;
        }
    }

    if n * m <= MAX_LCS_CELLS {
        emit_lcs_hunks(old_mid, new_mid, base, out);
    } else {
        emit_windowed_resync_hunks(old_mid, new_mid, base, out);
    }
}

fn emit_equal_len_hunks<T: PartialEq>(
    old: &[T],
    new: &[T],
    base: usize,
    out: &mut Vec<(Range<usize>, usize)>,
) {
    let mut i = 0;
    while i < old.len() {
        if old[i] == new[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < old.len() && old[i] != new[i] {
            i += 1;
        }
        out.push((base + start..base + i, i - start));
    }
}

fn emit_lcs_hunks<T: PartialEq>(
    old: &[T],
    new: &[T],
    base: usize,
    out: &mut Vec<(Range<usize>, usize)>,
) {
    let n = old.len();
    let m = new.len();
    let stride = m + 1;
    let mut dp = vec![0u16; (n + 1) * stride];

    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * stride + j] = if old[i] == new[j] {
                dp[(i + 1) * stride + (j + 1)] + 1
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
            };
        }
    }

    let mut i = 0usize;
    let mut j = 0usize;
    let mut hunk_start: Option<(usize, usize)> = None;

    while i < n && j < m {
        if old[i] == new[j] {
            if let Some((oi, nj)) = hunk_start.take() {
                out.push((base + oi..base + i, j - nj));
            }
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
            hunk_start.get_or_insert((i, j));
            i += 1;
        } else {
            hunk_start.get_or_insert((i, j));
            j += 1;
        }
    }

    if i < n || j < m {
        let (oi, nj) = hunk_start.unwrap_or((i, j));
        out.push((base + oi..base + n, m - nj));
    } else if let Some((oi, nj)) = hunk_start {
        out.push((base + oi..base + i, j - nj));
    }
}

/// Linear bounded-lookahead resynchronizer for large (>256 changed span) diffs
/// where `old.len() != new.len()`, e.g. prepending 1 item near the top while
/// modifying 1 item 400 rows below it.
fn emit_windowed_resync_hunks<T: PartialEq>(
    old: &[T],
    new: &[T],
    base: usize,
    out: &mut Vec<(Range<usize>, usize)>,
) {
    const LOOKAHEAD: usize = 12;
    let n = old.len();
    let m = new.len();
    let mut i = 0usize;
    let mut j = 0usize;
    let mut hunk_start: Option<(usize, usize)> = None;

    while i < n && j < m {
        if old[i] == new[j] {
            if let Some((oi, nj)) = hunk_start.take() {
                out.push((base + oi..base + i, j - nj));
            }
            i += 1;
            j += 1;
            continue;
        }

        hunk_start.get_or_insert((i, j));

        // Try to resync on at least 2 consecutive matching elements within LOOKAHEAD.
        let mut synced: Option<(usize, usize)> = None;
        'search: for dist in 1..=LOOKAHEAD {
            for di in 0..=dist {
                let dj = dist - di;
                if i + di < n && j + dj < m && old[i + di] == new[j + dj] {
                    let next_matches = (i + di + 1 == n && j + dj + 1 == m)
                        || (i + di + 1 < n && j + dj + 1 < m && old[i + di + 1] == new[j + dj + 1]);
                    if next_matches {
                        synced = Some((i + di, j + dj));
                        break 'search;
                    }
                }
            }
        }

        if let Some((ni, nj)) = synced {
            i = ni;
            j = nj;
        } else {
            i += 1;
            j += 1;
        }
    }

    if i < n || j < m {
        let (oi, nj) = hunk_start.unwrap_or((i, j));
        out.push((base + oi..base + n, m - nj));
    } else if let Some((oi, nj)) = hunk_start {
        out.push((base + oi..base + i, j - nj));
    }
}

// MARK: Relative ages & frozen/live subagent durations

/// Bucketed `< 60s` relative elapsed label (5-second steps under 1 minute) so
/// background messages and requests don't wake a 1 Hz timer continuously.
pub(crate) fn format_elapsed(seconds: u64) -> String {
    match seconds {
        0..=4 => "just now".into(),
        5..=59 => format!("{}s ago", (seconds / 5) * 5),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86_399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// Exact number of seconds until `format_elapsed(elapsed_secs)` produces a
/// different string.
pub(crate) fn seconds_until_age_changes(elapsed_secs: u64) -> u64 {
    match elapsed_secs {
        0..=59 => 5 - (elapsed_secs % 5),
        60..=3599 => 60 - (elapsed_secs % 60),
        3600..=86_399 => 3600 - (elapsed_secs % 3600),
        _ => 86_400 - (elapsed_secs % 86_400),
    }
}

/// Exact run duration label for a finished subagent (`"Ran 12s"`, `"Ran 2m 05s"`).
/// Finished subagents NEVER enter the age timer schedule!
pub(crate) fn format_finished_subagent_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0..=59 => format!("Ran {secs}s"),
        60..=3599 => {
            let mins = secs / 60;
            let rem = secs % 60;
            if rem == 0 {
                format!("Ran {mins}m")
            } else {
                format!("Ran {mins}m {rem:02}s")
            }
        }
        _ => {
            let hours = secs / 3600;
            let mins = (secs % 3600) / 60;
            if mins == 0 {
                format!("Ran {hours}h")
            } else {
                format!("Ran {hours}h {mins:02}m")
            }
        }
    }
}

/// Live duration label for an actively running subagent (`"12s"`, `"2m"`).
pub(crate) fn format_running_subagent_duration(elapsed_secs: u64) -> String {
    match elapsed_secs {
        0..=59 => format!("{elapsed_secs}s"),
        60..=3599 => format!("{}m", elapsed_secs / 60),
        3600..=86_399 => format!("{}h", elapsed_secs / 3600),
        _ => format!("{}d", elapsed_secs / 86_400),
    }
}

/// Seconds until `format_running_subagent_duration(elapsed_secs)` rolls over.
pub(crate) fn seconds_until_running_duration_changes(elapsed_secs: u64) -> u64 {
    match elapsed_secs {
        0..=59 => 1,
        60..=3599 => 60 - (elapsed_secs % 60),
        3600..=86_399 => 3600 - (elapsed_secs % 3600),
        _ => 86_400 - (elapsed_secs % 86_400),
    }
}

/// Compact bucketed live state duration for top-level agents (`"<5s"`, `"15s"`, `"3m"`, `"1h"`),
/// matching 5-second boundaries under 60s and 1-minute boundaries above 60s.
pub(crate) fn format_state_duration(elapsed_secs: u64) -> String {
    match elapsed_secs {
        0..=4 => "<5s".into(),
        5..=59 => format!("{}s", (elapsed_secs / 5) * 5),
        60..=3599 => format!("{}m", elapsed_secs / 60),
        3600..=86_399 => format!("{}h", elapsed_secs / 3600),
        _ => format!("{}d", elapsed_secs / 86_400),
    }
}

/// Shortest delay until any displayed live timestamp will change, or `None`
/// when there are no live timestamped items (e.g. only finished subagents!).
pub(crate) fn next_age_tick(
    running_subagent_instants: &[Instant],
    bucketed_instants: &[Instant],
    bucketed_systems: &[SystemTime],
    now_instant: Instant,
    now_system: SystemTime,
) -> Option<Duration> {
    let mut min_secs: Option<u64> = None;

    for &t in running_subagent_instants {
        let elapsed = now_instant.saturating_duration_since(t).as_secs();
        let wait = seconds_until_running_duration_changes(elapsed);
        min_secs = Some(min_secs.map_or(wait, |cur| cur.min(wait)));
        if min_secs == Some(1) {
            return Some(Duration::from_secs(1));
        }
    }

    for &t in bucketed_instants {
        let elapsed = now_instant.saturating_duration_since(t).as_secs();
        let wait = seconds_until_age_changes(elapsed);
        min_secs = Some(min_secs.map_or(wait, |cur| cur.min(wait)));
        if min_secs == Some(1) {
            return Some(Duration::from_secs(1));
        }
    }

    for &t in bucketed_systems {
        let elapsed = now_system.duration_since(t).unwrap_or_default().as_secs();
        let wait = seconds_until_age_changes(elapsed);
        min_secs = Some(min_secs.map_or(wait, |cur| cur.min(wait)));
        if min_secs == Some(1) {
            return Some(Duration::from_secs(1));
        }
    }

    min_secs.map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use impulse_kit::agents::task_messages::{Reply, TurnEnd};

    /// Simulates GPUI's `ListState::splice` back-to-front on a `Vec<(T, bool)>`
    /// where the `bool` tracks whether an item's cached height measurement
    /// survived untouched (`true` = kept measured, `false` = newly spliced).
    fn apply_hunks_simulated<T: Clone>(
        old: &[T],
        new: &[T],
        hunks: &[(Range<usize>, usize)],
    ) -> Vec<(T, bool)> {
        let mut items: Vec<(T, bool)> = old.iter().cloned().map(|x| (x, true)).collect();
        // Verify hunks are strictly ordered and non-overlapping.
        let mut prev_end = 0;
        for (range, _) in hunks {
            assert!(range.start >= prev_end, "overlapping hunks: {hunks:?}");
            assert!(range.end <= old.len(), "out-of-bounds hunk: {hunks:?}");
            prev_end = range.end;
        }

        // Convert old-coordinate hunks + new_count into exact slices of `new`
        // by tracking total delta, then apply back-to-front!
        let total_delta: isize = hunks
            .iter()
            .map(|(r, c)| *c as isize - r.len() as isize)
            .sum();
        assert_eq!(old.len() as isize + total_delta, new.len() as isize);

        let mut new_ranges = Vec::with_capacity(hunks.len());
        let mut running_delta: isize = 0;
        for (old_range, new_count) in hunks {
            let new_start = (old_range.start as isize + running_delta) as usize;
            new_ranges.push((old_range.clone(), new_start..new_start + *new_count));
            running_delta += *new_count as isize - old_range.len() as isize;
        }

        for (old_range, new_range) in new_ranges.into_iter().rev() {
            let replacement = new[new_range].iter().cloned().map(|x| (x, false));
            items.splice(old_range, replacement);
        }
        items
    }

    #[test]
    fn diff_hunks_preserves_middle_rows_on_two_distant_age_ticks() {
        let mut old: Vec<i32> = (0..50).collect();
        let mut new = old.clone();
        // Row 2 near top and row 47 near bottom change (e.g. "5s ago" -> "10s ago").
        new[2] = 200;
        new[47] = 4700;

        let hunks = diff_hunks(&old, &new);
        assert_eq!(hunks, vec![(2..3, 1), (47..48, 1)]);

        let result = apply_hunks_simulated(&old, &new, &hunks);
        let values: Vec<i32> = result.iter().map(|(v, _)| *v).collect();
        assert_eq!(values, new);
        // All 44 unchanged rows in between (3..47) stayed measured!
        for (ix, &(_, kept)) in result.iter().enumerate().take(47).skip(3) {
            assert!(kept, "row {ix} should remain measured");
        }
        old.clear();
    }

    #[test]
    fn diff_hunks_handles_prepend_plus_distant_update_without_unmeasuring_suffix() {
        // Section 1 at 0..5, Section 5 (300 messages) at 5..305.
        let old: Vec<i32> = (0..305).collect();
        let mut new = Vec::with_capacity(306);
        new.extend_from_slice(&[0, 1, 999, 3, 4]); // row 2 updated
        new.push(10_000); // 1 new message prepended at index 5!
        new.extend(5..305); // 300 historical messages unchanged!

        let hunks = diff_hunks(&old, &new);
        assert_eq!(hunks, vec![(2..3, 1), (5..5, 1)]);

        let result = apply_hunks_simulated(&old, &new, &hunks);
        let values: Vec<i32> = result.iter().map(|(v, _)| *v).collect();
        assert_eq!(values, new);
        // Rows 3..5 AND all 300 historical messages (now at 6..306) stayed measured!
        assert!(result[3].1 && result[4].1);
        for (ix, &(_, kept)) in result.iter().enumerate().take(306).skip(6) {
            assert!(kept, "historical message at {ix} was unmeasured!");
        }
    }

    #[test]
    fn diff_hunks_handles_large_windowed_prepend_middle_and_append() {
        // Exceeds MAX_LCS_CELLS (400 * 400 = 160_000 > 65_536) with changes at
        // top, middle, and bottom so prefix/suffix cannot strip it.
        let old: Vec<i32> = (0..400).collect();
        let mut new = Vec::with_capacity(402);
        new.push(-1); // prepended at very top
        new.extend(0..200);
        new.push(99_999); // inserted in middle
        new.extend(201..399); // 200 replaced/shifted, 399 modified at end
        new.push(88_888);
        new.push(77_777);

        let hunks = diff_hunks(&old, &new);
        let result = apply_hunks_simulated(&old, &new, &hunks);
        let values: Vec<i32> = result.iter().map(|(v, _)| *v).collect();
        assert_eq!(values, new);

        let kept_measured = result.iter().filter(|(_, kept)| *kept).count();
        assert!(
            kept_measured > 380,
            "expected >380 rows to stay measured, got {kept_measured}"
        );
    }

    #[test]
    fn idx_free_message_rows_preserve_suffix_equality_on_prepend() {
        let make_msg = |id: &str, body: &str| MessageEntry {
            key: format!("live:{id}"),
            id: id.into(),
            sender_pane: "p1".into(),
            sender_folder: None,
            sender_label: "main".into(),
            target_pane: "p2".into(),
            target_folder: None,
            target_label: "task-a".into(),
            target_agent: "Claude Code".into(),
            body_preview: body.into(),
            full_body: body.into(),
            reply_preview: None,
            full_reply: None,
            status: MessageDeliveryStatus::Delivered,
            waiting_for: None,
            is_note: false,
            is_historical: false,
            sent: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        };

        let to_rows = |msgs: &[MessageEntry]| -> Vec<ActivityRow> {
            let len = msgs.len();
            msgs.iter()
                .enumerate()
                .map(|(i, m)| ActivityRow::Message {
                    msg: m.clone(),
                    age: "5m ago".into(),
                    expanded: false,
                    selected: false,
                    is_first: i == 0,
                    is_last: i + 1 == len,
                    is_last_section: true,
                })
                .collect()
        };

        let old_msgs = vec![
            make_msg("m3", "third"),
            make_msg("m2", "second"),
            make_msg("m1", "first"),
        ];
        let mut new_msgs = vec![make_msg("m4", "fourth")];
        new_msgs.extend(old_msgs.clone());

        let old_rows = to_rows(&old_msgs);
        let new_rows = to_rows(&new_msgs);

        // `m2` and `m1` must remain strictly equal (`PartialEq`) despite shifting index!
        assert!(old_rows[1] == new_rows[2]);
        assert!(old_rows[2] == new_rows[3]);

        // Only `m4` (new is_first=true) and `m3` (is_first: true -> false) are spliced;
        // the trailing suffix (`m2`, `m1`) is untouched!
        let hunks = diff_hunks(&old_rows, &new_rows);
        assert_eq!(hunks, vec![(0..1, 2)]);
    }

    #[test]
    fn seconds_until_age_changes_matches_every_boundary() {
        for s in 0..7_500 {
            let cur = format_elapsed(s);
            let wait = seconds_until_age_changes(s);
            assert!(wait >= 1, "wait must be >= 1 at s={s}");
            for delta in 1..wait {
                assert_eq!(
                    format_elapsed(s + delta),
                    cur,
                    "changed early at s={s} + {delta} (expected wait={wait})"
                );
            }
            assert_ne!(
                format_elapsed(s + wait),
                cur,
                "did not change at boundary s={s} + {wait}"
            );
        }
        assert_eq!(seconds_until_age_changes(86_399), 1);
        assert_eq!(seconds_until_age_changes(86_400), 86_400);
    }

    #[test]
    fn finished_subagent_durations_are_frozen_and_never_wake_timer() {
        assert_eq!(
            format_finished_subagent_duration(Duration::from_secs(12)),
            "Ran 12s"
        );
        assert_eq!(
            format_finished_subagent_duration(Duration::from_secs(125)),
            "Ran 2m 05s"
        );
        assert_eq!(
            format_finished_subagent_duration(Duration::from_secs(180)),
            "Ran 3m"
        );
        assert_eq!(
            format_finished_subagent_duration(Duration::from_secs(3720)),
            "Ran 1h 02m"
        );

        let now_i = Instant::now();
        let now_s = SystemTime::now();
        // When only finished subagents exist, `running_subagent_instants` is empty -> `None`!
        assert_eq!(next_age_tick(&[], &[], &[], now_i, now_s), None);

        // Two old messages align with the soonest minute rollover, not 1s polling.
        let five_min = now_i - Duration::from_secs(300);
        let two_min_fifty = now_s - Duration::from_secs(170);
        assert_eq!(
            next_age_tick(&[], &[five_min], &[two_min_fifty], now_i, now_s),
            Some(Duration::from_secs(10))
        );

        // A running subagent < 60s ticks at 1s; > 60s ticks on minute boundary.
        let running_10s = now_i - Duration::from_secs(10);
        assert_eq!(
            next_age_tick(&[running_10s], &[five_min], &[], now_i, now_s),
            Some(Duration::from_secs(1))
        );
        let running_90s = now_i - Duration::from_secs(90);
        assert_eq!(
            next_age_tick(&[running_90s], &[], &[], now_i, now_s),
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn order_repo_topology_groups_coordinator_then_child_and_nested_tasks() {
        let nodes = vec![
            TopologyNode {
                canonical_root: "/code/repo.worktrees/task-b".into(),
                workspace_name: "task-b".into(),
                is_task: true,
                requested_from: Some("/code/repo".into()),
            },
            TopologyNode {
                canonical_root: "/code/repo.worktrees/subtask-b1".into(),
                workspace_name: "subtask-b1".into(),
                is_task: true,
                requested_from: Some("/code/repo.worktrees/task-b".into()),
            },
            TopologyNode {
                canonical_root: "/code/repo".into(),
                workspace_name: "repo".into(),
                is_task: false,
                requested_from: None,
            },
            TopologyNode {
                canonical_root: "/code/repo.worktrees/task-a".into(),
                workspace_name: "task-a".into(),
                is_task: true,
                requested_from: None, // adopted/user task attaches under live main checkout
            },
        ];
        let placed = order_repo_topology(&nodes, &HashMap::new());
        let summary: Vec<(&str, usize, bool)> = placed
            .iter()
            .map(|p| {
                (
                    nodes[p.index].workspace_name.as_str(),
                    p.depth,
                    p.is_coordinator,
                )
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                ("repo", 0, true),
                ("task-b", 1, false),
                ("subtask-b1", 2, false),
                ("task-a", 1, false),
            ]
        );
    }

    #[test]
    fn order_repo_topology_handles_tasks_without_live_main_and_cycles() {
        let mut names = HashMap::new();
        names.insert("/code/repo".into(), "repo".into());
        let nodes = vec![
            TopologyNode {
                canonical_root: "/code/repo.worktrees/t1".into(),
                workspace_name: "t1".into(),
                is_task: true,
                requested_from: Some("/code/repo.worktrees/t2".into()),
            },
            TopologyNode {
                canonical_root: "/code/repo.worktrees/t2".into(),
                workspace_name: "t2".into(),
                is_task: true,
                requested_from: Some("/code/repo.worktrees/t1".into()),
            },
            TopologyNode {
                canonical_root: "/code/repo.worktrees/t3".into(),
                workspace_name: "t3".into(),
                is_task: true,
                requested_from: Some("/code/repo".into()),
            },
        ];
        let placed = order_repo_topology(&nodes, &names);
        assert_eq!(placed.len(), 3);
        let t3 = placed
            .iter()
            .find(|p| nodes[p.index].workspace_name == "t3")
            .unwrap();
        assert_eq!(t3.depth, 0);
        assert_eq!(t3.parent_label.as_deref(), Some("repo"));
    }

    #[test]
    fn hydrate_messages_enriches_live_and_appends_historical_without_id_collision() {
        // Current session has a brand-new `m1` sent at t=2000.
        let live = vec![ActivityMessage {
            id: "m1".into(),
            sender_pane: "pane-main".into(),
            sender_label: "impulse (Claude Code)".into(),
            target_pane: "pane-task".into(),
            target_label: "task-1 (Claude Code)".into(),
            target_agent: "Claude Code".into(),
            body: "Current session\nprompt".into(),
            body_preview: "Current session prompt".into(),
            reply: Some("Current preview\nwith full multiline details".into()),
            reply_preview: Some("Current preview".into()),
            status: MessageDeliveryStatus::Replied,
            waiting_for: None,
            is_note: false,
            sent: UNIX_EPOCH + Duration::from_secs(2_000),
        }];
        // `replies.json` has BOTH an old `m1` from BEFORE restart (t=1000)
        // AND the `SavedReply` for the current session's `m1` (t=2000) with multiline text!
        let saved = vec![
            SavedReply {
                id: "m1".into(),
                sender_root: "/code/impulse".into(),
                sender_label: "impulse".into(),
                target_folder: "/code/impulse.worktrees/old-task".into(),
                target_name: "old-task".into(),
                target_is_main: false,
                agent: "Claude Code".into(),
                body: "Historical pre-restart\nmultiline body".into(),
                reply: Reply {
                    text: Some("Historical full reply\nline 2".into()),
                    ended: TurnEnd::Finished,
                },
                sent: 1_000,
                answered: 1_050,
            },
            SavedReply {
                id: "m1".into(),
                sender_root: "/code/impulse".into(),
                sender_label: "impulse (Claude Code)".into(),
                target_folder: "/code/impulse.worktrees/task-1".into(),
                target_name: "task-1".into(),
                target_is_main: false,
                agent: "Claude Code".into(),
                body: "Current session\nprompt".into(),
                reply: Reply {
                    text: Some("Current preview\nwith full multiline details".into()),
                    ended: TurnEnd::Finished,
                },
                sent: 2_000,
                answered: 2_010,
            },
        ];

        let hydrated = hydrate_messages(&live, &saved, &HashMap::new());
        assert_eq!(hydrated.len(), 2);

        // First (newest): live m1, enriched with full multiline body & reply!
        assert!(!hydrated[0].is_historical);
        assert_eq!(hydrated[0].key, "live:m1");
        assert_eq!(hydrated[0].full_body, "Current session\nprompt");
        assert!(hydrated[0]
            .full_reply
            .as_deref()
            .unwrap()
            .contains("with full multiline details"));

        // Second (older): historical m1 from prior session, distinct key!
        assert!(hydrated[1].is_historical);
        assert!(hydrated[1].key.starts_with("saved:1000:m1:"));
        assert_eq!(
            hydrated[1].full_body,
            "Historical pre-restart\nmultiline body"
        );
    }

    #[test]
    fn adjusted_scroll_top_index_accounts_for_earlier_hunk_insertions_and_deletions() {
        // 3 rows inserted at index 2 (2..2 -> 3), and row 20 updated in place (20..21 -> 1):
        // old top row 20 is now at index 23!
        let hunks = vec![(2..2, 3), (20..21, 1)];
        assert_eq!(adjusted_scroll_top_index(20, 43, &hunks), 23);

        // 4 rows deleted before top row 10 (1..5 -> 0), row 10 updated (10..11 -> 1):
        // old top row 10 is now at index 6!
        let hunks_del = vec![(1..5, 0), (10..11, 1)];
        assert_eq!(adjusted_scroll_top_index(10, 16, &hunks_del), 6);
        assert_eq!(adjusted_scroll_top_index(10, 0, &hunks_del), 0);

        // Shrinking a 15-row section (10..25) to 2 replacement rows while scrolled
        // to old row 18 clamps within the replacement hunk (index 11), never
        // overshooting into unrelated rows below the collapsed section!
        let hunks_shrink = vec![(10..25, 2)];
        assert_eq!(adjusted_scroll_top_index(10, 17, &hunks_shrink), 10);
        assert_eq!(adjusted_scroll_top_index(11, 17, &hunks_shrink), 11);
        assert_eq!(adjusted_scroll_top_index(18, 17, &hunks_shrink), 11);

        // Deleting rows 10..25 completely (`new_count == 0`) lands on index 10.
        let hunks_collapse = vec![(10..25, 0)];
        assert_eq!(adjusted_scroll_top_index(18, 15, &hunks_collapse), 10);
    }

    #[test]
    fn filter_keys_and_clean_task_brief_behave_consistently() {
        assert_eq!(
            ActivityFilter::from_key("1"),
            Some(ActivityFilter::NeedsYou)
        );
        assert_eq!(ActivityFilter::from_key("2"), Some(ActivityFilter::Agents));
        assert_eq!(ActivityFilter::from_key("3"), Some(ActivityFilter::Waits));
        assert_eq!(
            ActivityFilter::from_key("4"),
            Some(ActivityFilter::Subagents)
        );
        assert_eq!(
            ActivityFilter::from_key("5"),
            Some(ActivityFilter::Messages)
        );
        assert_eq!(ActivityFilter::from_key("0"), Some(ActivityFilter::All));
        assert_eq!(ActivityFilter::from_key("9"), None);

        let f = ActivityFilter::All.toggle(ActivityFilter::Agents);
        assert_eq!(f, ActivityFilter::Agents);
        assert!(f.includes(SectionKind::Agents));
        assert!(!f.includes(SectionKind::Messages));
        // Clicking the active filter toggles back to All.
        assert_eq!(f.toggle(ActivityFilter::Agents), ActivityFilter::All);
        assert_eq!(RepoScope::AllWorkspaces.toggle(), RepoScope::CurrentRepo);

        assert_eq!(
            clean_task_brief("  Goal: Fix GPU scrollbar busting  "),
            Some("Fix GPU scrollbar busting")
        );
        assert_eq!(clean_task_brief("GOAL:"), None);
        assert_eq!(
            clean_task_brief("Implement fleet tree"),
            Some("Implement fleet tree")
        );
    }
}
