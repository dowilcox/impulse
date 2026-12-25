//! Coalesced snapshot builder and `ActivitySnapshot` / `SavedReply` /
//! `TaskRegistry` caches for `AgentActivityView`.
//!
//! Runs strictly outside `render()` so reading `TerminalView`, `Workbench`,
//! `RepositoryStore`, and `ProblemStore` never registers them in GPUI's
//! `accessed_entities` for `ActivityContent`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Instant, SystemTime};

use gpui_kit::{App, EntityId, SharedString, WeakEntity};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::task_messages::{self, SavedReply};
use impulse_kit::git::task_registry::{self, TaskRegistry};
use impulse_kit::problems::Severity;

use super::model::{
    clean_task_brief, format_elapsed, format_finished_subagent_duration,
    format_running_subagent_duration, format_state_duration, hydrate_messages, order_repo_topology,
    ActivityFilter, ActivityRow, CachedFinishItem, FleetAgentEntry, HeaderCounts, HeldDraftEntry,
    MessageEntry, NeedsInputEntry, RepoScope, RowKey, SectionKind, SubagentEntry, TopologyNode,
};
use crate::agent_messages::{self, ActivitySnapshot};
use crate::agent_requests::InboxPendingItem;
use crate::repository_state::RepositoryStore;
use crate::workbench::Workbench;
use crate::workspace::{Kind, Surface};

/// Interactive view state owned by `AgentActivityView` and baked into rows so
/// `ActivityContent::render` stays 100% pure and cacheable.
#[derive(Clone, Default)]
pub(crate) struct ViewUiState {
    pub filter: ActivityFilter,
    pub repo_scope: RepoScope,
    pub collapsed_sections: HashSet<SectionKind>,
    pub expanded_messages: HashSet<String>,
    pub expanded_subagents: HashSet<(EntityId, String)>,
    pub selected: Option<RowKey>,
    pub steering_terminal: Option<EntityId>,
}

/// Caches expensive cross-session/mailbox data across subagent-only (`20 Hz`)
/// and UI-only (`j`/`k` selection, expand, filter) refreshes.
#[derive(Default)]
pub(crate) struct ActivityCache {
    /// Cached `(ACTIVITY_REV, Rc<ActivitySnapshot>)`. Reused whenever
    /// `ACTIVITY_REV` is unchanged (e.g. during 20 Hz `SUBAGENT_ACTIVITY_REV`
    /// tool hooks, relative-age ticks, or keyboard selection moves!).
    mailbox: Option<(u64, Rc<ActivitySnapshot>)>,
    /// Cached `(mtime, Rc<Vec<SavedReply>>)` keyed by `common_git_directory`.
    saved_replies: HashMap<String, (Option<SystemTime>, Rc<Vec<SavedReply>>)>,
    /// Cached `(mtime, Rc<TaskRegistry>)` keyed by `common_git_directory`.
    registries: HashMap<String, (Option<SystemTime>, Rc<TaskRegistry>)>,
}

impl ActivityCache {
    fn mailbox_snapshot(&mut self, activity_rev: u64, cx: &App) -> Rc<ActivitySnapshot> {
        if let Some((rev, snap)) = &self.mailbox {
            if *rev == activity_rev {
                return snap.clone();
            }
        }
        let snap = Rc::new(agent_messages::activity_snapshot(cx));
        self.mailbox = Some((activity_rev, snap.clone()));
        snap
    }

    fn saved_replies_for(&mut self, common_dir: &str) -> Rc<Vec<SavedReply>> {
        let path = task_messages::saved_replies_path(common_dir);
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if let Some((cached_mtime, cached)) = self.saved_replies.get(common_dir) {
            if *cached_mtime == mtime {
                return cached.clone();
            }
        }
        let loaded = Rc::new(if mtime.is_some() {
            task_messages::saved_replies(common_dir)
        } else {
            Vec::new()
        });
        self.saved_replies
            .insert(common_dir.to_string(), (mtime, loaded.clone()));
        loaded
    }

    fn task_registry_for(&mut self, common_dir: &str) -> Rc<TaskRegistry> {
        let path = Path::new(common_dir).join("impulse").join("tasks.json");
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if let Some((cached_mtime, cached)) = self.registries.get(common_dir) {
            if *cached_mtime == mtime {
                return cached.clone();
            }
        }
        let loaded = Rc::new(if mtime.is_some() {
            TaskRegistry::load(common_dir)
        } else {
            TaskRegistry::default()
        });
        self.registries
            .insert(common_dir.to_string(), (mtime, loaded.clone()));
        loaded
    }
}

pub(crate) struct SnapshotState {
    pub revision: (u64, u64),
    pub counts: HeaderCounts,
    pub rows: Vec<ActivityRow>,
    /// `(row_index_in_rows, RowKey)` for every actionable row currently rendered.
    pub actionable: Vec<(usize, RowKey)>,
    pub has_spinners: bool,
    pub running_subagent_instants: Vec<Instant>,
    pub bucketed_instants: Vec<Instant>,
    pub bucketed_systems: Vec<SystemTime>,
}

struct WorkspaceMeta {
    workspace_id: u64,
    canonical_root: String,
    root: PathBuf,
    trusted: bool,
    name: String,
    branch: String,
    repo_key: String,
    repo_name: String,
    common_dir: Option<String>,
    is_task: bool,
    task_brief: Option<String>,
    diff_stat: Option<(usize, usize)>,
    overlap_files_count: usize,
    overlap_tooltip: SharedString,
    ports_chip: Option<String>,
    ports_tooltip: SharedString,
    lsp_errors: usize,
    terminals: Vec<gpui_kit::Entity<crate::terminal_view::TerminalView>>,
}

/// Counts LSP error diagnostics owned by `root`:
/// - `Kind::Scratch` workspaces (`$HOME`) always report `0` errors so unrelated
///   files anywhere under `$HOME` never pollute Scratch.
/// - For `Kind::Folder` workspaces, assigns each diagnostic only to the deepest
///   open `Kind::Folder` workspace root containing it.
fn count_lsp_errors_for_root(
    root: &Path,
    is_scratch: bool,
    folder_roots: &[&Path],
    error_paths: &[String],
) -> usize {
    if is_scratch || error_paths.is_empty() {
        return 0;
    }
    let root_components = root.components().count();
    error_paths
        .iter()
        .filter(|p| {
            let path = Path::new(p.as_str());
            path.starts_with(root)
                && !folder_roots.iter().any(|other| {
                    *other != root
                        && other.components().count() > root_components
                        && path.starts_with(other)
                })
        })
        .count()
}

/// Returns whether a workspace should count as a distinct repository in
/// `counts.repo_count` (skipping `Kind::Scratch` unless it hosts a live agent).
fn should_count_workspace_repo(kind: Kind, has_live_agent: bool) -> bool {
    kind != Kind::Scratch || has_live_agent
}

pub(crate) fn build_snapshot_state(
    workbench_weak: &WeakEntity<Workbench>,
    cache: &mut ActivityCache,
    ui: &ViewUiState,
    cx: &App,
) -> SnapshotState {
    let revision = agent_messages::activity_view_revision();
    let mailbox = cache.mailbox_snapshot(revision.0, cx);

    let now_instant = Instant::now();
    let now_system = SystemTime::now();

    // Determine active workspace's repository key & label and collect workspace
    // metadata scoped to our owning `Workbench` window (preventing per-window
    // `ws.id` collisions and ensuring every row action targets `self.workbench`).
    let mut current_repo_key: Option<String> = None;
    let mut current_repo_name: Option<String> = None;
    let mut workspaces_meta: Vec<WorkspaceMeta> = Vec::new();
    let mut repo_keys_seen: Vec<String> = Vec::new();
    let mut common_dirs: Vec<String> = Vec::new();
    let mut pane_to_repo: HashMap<String, String> = HashMap::new();
    let mut ws_id_to_repo: HashMap<u64, String> = HashMap::new();
    let mut folder_labels: HashMap<String, String> = HashMap::new();
    let mut known_workspace_names: HashMap<String, String> = HashMap::new();

    if let Some(wb_entity) = workbench_weak.upgrade() {
        let wb = wb_entity.read(cx);
        if let Some(ws) = wb.workspaces.get(wb.active) {
            let canon = task_registry::canonical(&ws.root.to_string_lossy());
            let rkey = ws.task.common_dir.clone().unwrap_or_else(|| canon.clone());
            let rname = ws.task.repository_name().unwrap_or_else(|| ws.name());
            current_repo_key = Some(rkey);
            current_repo_name = Some(rname);
        }

        // O(1) fast-path check for LSP errors; only traverse problems if errors > 0!
        let problem_store = wb.problems.read(cx);
        let all_error_paths: Vec<String> = if problem_store.counts().errors > 0 {
            problem_store
                .all()
                .into_iter()
                .filter(|p| p.severity == Severity::Error)
                .map(|p| p.path)
                .collect()
        } else {
            Vec::new()
        };

        let folder_roots: Vec<&Path> = wb
            .workspaces
            .iter()
            .filter(|w| w.kind != Kind::Scratch)
            .map(|w| w.root.as_path())
            .collect();

        for ws in &wb.workspaces {
            let canon = task_registry::canonical(&ws.root.to_string_lossy());
            let repo_key = ws.task.common_dir.clone().unwrap_or_else(|| canon.clone());
            let repo_name = ws.task.repository_name().unwrap_or_else(|| ws.name());

            let terminals: Vec<_> = ws
                .all_surfaces()
                .filter_map(Surface::terminal)
                .cloned()
                .collect();
            let mut has_live_agent = false;
            for term in &terminals {
                let tracker = &term.read(cx).agent;
                if tracker.agent.is_some() && tracker.machine.state() != AgentState::Exited {
                    has_live_agent = true;
                }
                pane_to_repo.insert(tracker.id.clone(), repo_key.clone());
            }

            if should_count_workspace_repo(ws.kind, has_live_agent)
                && !repo_keys_seen.contains(&repo_key)
            {
                repo_keys_seen.push(repo_key.clone());
            }
            if let Some(common) = &ws.task.common_dir {
                if !common_dirs.contains(common) {
                    common_dirs.push(common.clone());
                }
            }

            let ws_name = ws.name();
            if ws.kind != Kind::Scratch {
                known_workspace_names.insert(canon.clone(), ws_name.clone());
                folder_labels
                    .entry(canon.clone())
                    .or_insert_with(|| ws_name.clone());
            }
            ws_id_to_repo.insert(ws.id, repo_key.clone());

            let trusted = wb.trust.is_trusted(&canon);
            let task_brief = ws
                .task
                .brief
                .as_deref()
                .and_then(clean_task_brief)
                .map(str::to_string);

            let diff_stat = (ws.kind != Kind::Scratch)
                .then(|| RepositoryStore::summary_existing(&ws.root, cx))
                .flatten()
                .filter(|s| s.changed > 0)
                .map(|s| (s.added, s.removed));

            let (overlap_files_count, overlap_tooltip) = if ws.task.overlaps.is_empty() {
                (0, SharedString::default())
            } else {
                let mut shared: Vec<&String> =
                    ws.task.overlaps.iter().flat_map(|p| &p.files).collect();
                shared.sort();
                shared.dedup();
                let tip = ws
                    .task
                    .overlaps
                    .iter()
                    .map(|pair| {
                        let other = pair.other(&canon);
                        let n = pair.files.len();
                        format!(
                            "Shares {n} file{} with {}",
                            if n == 1 { "" } else { "s" },
                            other.name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (shared.len(), SharedString::from(tip))
            };

            let ports_chip = impulse_kit::listening_ports::chip(&ws.ports);
            let ports_tooltip = if ws.ports.is_empty() {
                SharedString::default()
            } else {
                SharedString::from(
                    ws.ports
                        .iter()
                        .map(|p| format!(":{} {}", p.port, p.process))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            };

            let lsp_errors = count_lsp_errors_for_root(
                &ws.root,
                ws.kind == Kind::Scratch,
                &folder_roots,
                &all_error_paths,
            );

            workspaces_meta.push(WorkspaceMeta {
                workspace_id: ws.id,
                canonical_root: canon,
                root: ws.root.clone(),
                trusted,
                name: ws_name,
                branch: ws.branch.clone(),
                repo_key,
                repo_name,
                common_dir: ws.task.common_dir.clone(),
                is_task: ws.task.is_task,
                task_brief,
                diff_stat,
                overlap_files_count,
                overlap_tooltip,
                ports_chip,
                ports_tooltip,
                lsp_errors,
                terminals,
            });
        }
    }

    let repo_count = repo_keys_seen.len();
    let effective_scope = if repo_count > 1 {
        ui.repo_scope
    } else {
        RepoScope::AllWorkspaces
    };
    let matches_repo = |rkey: &str| -> bool {
        match effective_scope {
            RepoScope::AllWorkspaces => true,
            RepoScope::CurrentRepo => current_repo_key.as_deref() == Some(rkey),
        }
    };

    // Load cached TaskRegistries for open common git dirs (for `requested_from` lineage).
    let mut registries_by_common: HashMap<String, Rc<TaskRegistry>> = HashMap::new();
    for common in &common_dirs {
        registries_by_common.insert(common.clone(), cache.task_registry_for(common));
    }

    // Collect NeedsInput, HeldDraft, Subagents, and Fleet topology across open workspaces.
    let mut needs_input_items: Vec<NeedsInputEntry> = Vec::new();
    let mut held_draft_items: Vec<HeldDraftEntry> = Vec::new();
    let mut subagents: Vec<SubagentEntry> = Vec::new();

    // Group live top-level agents by `repo_key` preserving repo appearance order.
    struct RawAgentInfo {
        terminal: gpui_kit::Entity<crate::terminal_view::TerminalView>,
        agent_name: String,
        state: AgentState,
        since: Instant,
        status_message: Option<String>,
        last_tool: Option<String>,
        requested_tool: Option<String>,
        last_turn_message: Option<String>,
        turn_ended: Option<&'static str>,
        running_subs: usize,
        total_subs: usize,
        turn_count: usize,
    }
    struct RawWsAgents<'a> {
        ws: &'a WorkspaceMeta,
        requested_from: Option<String>,
        agents: Vec<RawAgentInfo>,
    }
    let mut repo_order: Vec<(String, String)> = Vec::new();
    let mut by_repo: BTreeMap<String, Vec<RawWsAgents<'_>>> = BTreeMap::new();

    for ws in &workspaces_meta {
        if !matches_repo(&ws.repo_key) {
            continue;
        }
        let requested_from = ws
            .common_dir
            .as_ref()
            .and_then(|c| registries_by_common.get(c))
            .and_then(|reg| reg.record_for_path(&ws.canonical_root))
            .and_then(|rec| rec.requested_from.as_deref())
            .map(task_registry::canonical);

        let mut ws_live_agents = Vec::new();

        for terminal in &ws.terminals {
            let view = terminal.read(cx);
            let tracker = &view.agent;
            let parent_id = terminal.entity_id();
            let parent_weak = terminal.downgrade();
            let pane_id = tracker.id.clone();
            let agent_display = tracker
                .agent
                .as_ref()
                .map(|a| a.display_name.clone())
                .unwrap_or_else(|| "Terminal".into());

            // Held inter-agent message (`WaitingOnDraft`) on this terminal.
            if let Some(sender_label) = agent_messages::held_for_draft(&pane_id) {
                held_draft_items.push(HeldDraftEntry {
                    terminal: parent_weak.clone(),
                    terminal_id: parent_id,
                    pane_id: pane_id.clone(),
                    workspace_root: ws.root.clone(),
                    trusted: ws.trusted,
                    workspace_name: ws.name.clone(),
                    agent_name: agent_display.clone(),
                    sender_label,
                });
            }

            // Subagents launched by this terminal.
            let subs = tracker.subagents.all();
            let running_sub_count = tracker.subagents.running_count();
            let total_sub_count = subs.len();
            for sub in subs {
                let worktree_exists = sub
                    .worktree
                    .as_ref()
                    .is_some_and(|folder| Path::new(folder).is_dir());
                subagents.push(SubagentEntry {
                    parent_terminal: parent_weak.clone(),
                    parent_id,
                    parent_pane_id: pane_id.clone(),
                    parent_workspace_root: ws.root.clone(),
                    parent_trusted: ws.trusted,
                    subagent_id: sub.id.clone(),
                    parent_agent: agent_display.clone(),
                    workspace_name: ws.name.clone(),
                    label: sub.label(),
                    role: sub.agent_type.clone(),
                    last_tool: sub.last_tool.clone(),
                    running: sub.is_running(),
                    started: sub.started,
                    finished: sub.finished,
                    worktree: sub.worktree.clone(),
                    worktree_exists,
                    isolated: sub.isolated,
                    awaits_report: sub.awaits_report(),
                    edits_shared_checkout: sub.edits_shared_checkout(),
                    result: sub.result.clone(),
                });
            }

            // Live top-level agent check (`agent.is_some()` and `state != Exited`).
            if tracker.agent.is_some() {
                let state = tracker.machine.state();
                if state != AgentState::Exited {
                    let since = tracker.machine.since();
                    let turn_count = crate::agent_checkpoints::turns(&pane_id).len();
                    let status_msg = tracker.status_message.clone();
                    let requested_tool = tracker.requested_tool().map(str::to_owned);
                    let last_tool = tracker.last_tool.clone();
                    let last_turn_message = tracker
                        .last_turn_message
                        .as_deref()
                        .map(|m| super::model::compact_preview(m, 160))
                        .filter(|s| !s.is_empty());
                    let turn_ended = tracker.turn_ended_label();

                    if state == AgentState::NeedsInput {
                        needs_input_items.push(NeedsInputEntry {
                            terminal: parent_weak.clone(),
                            terminal_id: parent_id,
                            pane_id: pane_id.clone(),
                            workspace_root: ws.root.clone(),
                            trusted: ws.trusted,
                            workspace_name: ws.name.clone(),
                            agent_name: agent_display.clone(),
                            requested_tool: requested_tool.clone(),
                            status_message: status_msg.clone(),
                            turn_count,
                            since,
                        });
                    }

                    ws_live_agents.push(RawAgentInfo {
                        terminal: terminal.clone(),
                        agent_name: agent_display,
                        state,
                        since,
                        status_message: status_msg,
                        last_tool,
                        requested_tool,
                        last_turn_message,
                        turn_ended,
                        running_subs: running_sub_count,
                        total_subs: total_sub_count,
                        turn_count,
                    });
                }
            }
        }

        if !ws_live_agents.is_empty() {
            if !repo_order.iter().any(|(k, _)| k == &ws.repo_key) {
                repo_order.push((ws.repo_key.clone(), ws.repo_name.clone()));
            }
            by_repo
                .entry(ws.repo_key.clone())
                .or_default()
                .push(RawWsAgents {
                    ws,
                    requested_from,
                    agents: ws_live_agents,
                });
        }
    }

    // Sort subagents: running first, then newest started first.
    subagents.sort_by(|a, b| b.running.cmp(&a.running).then(b.started.cmp(&a.started)));
    let running_subagents = subagents.iter().filter(|s| s.running).count();
    let finished_subagents = subagents.len().saturating_sub(running_subagents);

    // Pending approvals & Finish-ready tasks (filtered by RepoScope when active).
    let raw_pending = workbench_weak
        .upgrade()
        .map(|w| w.read(cx).pending_inbox_items(cx))
        .unwrap_or_default();
    let pending: Vec<InboxPendingItem> = raw_pending
        .into_iter()
        .filter(|item| {
            if effective_scope == RepoScope::AllWorkspaces {
                return true;
            }
            match item {
                InboxPendingItem::Request(req) => match &req.repository {
                    Some(repo) => {
                        current_repo_name.as_deref() == Some(repo.as_str())
                            || current_repo_key.as_deref() == Some(repo.as_str())
                    }
                    None => true,
                },
                InboxPendingItem::FinishReady(fin) => {
                    ws_id_to_repo
                        .get(&fin.info.workspace_id)
                        .is_some_and(|rk| matches_repo(rk))
                        || current_repo_name.as_deref() == Some(fin.info.repository.as_str())
                }
            }
        })
        .collect();

    // Filter waits by RepoScope.
    let waits: Vec<_> = mailbox
        .waits
        .iter()
        .filter(|w| {
            if effective_scope == RepoScope::AllWorkspaces {
                return true;
            }
            pane_to_repo
                .get(&w.waiter_pane)
                .is_some_and(|rk| matches_repo(rk))
                || pane_to_repo
                    .get(&w.target_pane)
                    .is_some_and(|rk| matches_repo(rk))
        })
        .cloned()
        .collect();

    // Filter live messages + collect cached `SavedReply`s for matching repos.
    let filtered_live_msgs: Vec<_> = mailbox
        .messages
        .iter()
        .filter(|m| {
            if effective_scope == RepoScope::AllWorkspaces {
                return true;
            }
            pane_to_repo
                .get(&m.sender_pane)
                .is_some_and(|rk| matches_repo(rk))
                || pane_to_repo
                    .get(&m.target_pane)
                    .is_some_and(|rk| matches_repo(rk))
        })
        .cloned()
        .collect();

    let mut all_saved_replies: Vec<SavedReply> = Vec::new();
    for common in &common_dirs {
        if !matches_repo(common) {
            continue;
        }
        all_saved_replies.extend(cache.saved_replies_for(common).iter().cloned());
    }
    let messages: Vec<MessageEntry> =
        hydrate_messages(&filtered_live_msgs, &all_saved_replies, &folder_labels);

    // Flatten fleet groups & count active/working agents.
    struct BuiltRepoFleet {
        repo_key: String,
        repo_name: String,
        task_count: usize,
        entries: Vec<FleetAgentEntry>,
    }
    let mut fleet_groups: Vec<BuiltRepoFleet> = Vec::with_capacity(repo_order.len());
    let mut total_agents = 0usize;
    let mut working_agents = 0usize;

    for (repo_key, repo_name) in &repo_order {
        let Some(raw_nodes) = by_repo.get(repo_key) else {
            continue;
        };
        let topo_inputs: Vec<TopologyNode> = raw_nodes
            .iter()
            .map(|r| TopologyNode {
                canonical_root: r.ws.canonical_root.clone(),
                workspace_name: r.ws.name.clone(),
                is_task: r.ws.is_task,
                requested_from: r.requested_from.clone(),
            })
            .collect();
        let placed = order_repo_topology(&topo_inputs, &known_workspace_names);
        let mut group_entries = Vec::new();
        let mut task_count = 0usize;
        for p in placed {
            let raw = &raw_nodes[p.index];
            if raw.ws.is_task {
                task_count += 1;
            }
            for info in &raw.agents {
                total_agents += 1;
                if info.state == AgentState::Working {
                    working_agents += 1;
                }
                group_entries.push(FleetAgentEntry {
                    terminal: info.terminal.downgrade(),
                    terminal_id: info.terminal.entity_id(),
                    pane_id: info.terminal.read(cx).agent.id.clone(),
                    workspace_id: raw.ws.workspace_id,
                    workspace_root: raw.ws.root.clone(),
                    trusted: raw.ws.trusted,
                    workspace_name: raw.ws.name.clone(),
                    branch: raw.ws.branch.clone(),
                    is_task: raw.ws.is_task,
                    is_coordinator: p.is_coordinator,
                    depth: p.depth,
                    parent_label: p.parent_label.clone(),
                    agent_name: info.agent_name.clone(),
                    state: info.state,
                    since: info.since,
                    status_message: info.status_message.clone(),
                    last_tool: info.last_tool.clone(),
                    requested_tool: info.requested_tool.clone(),
                    last_turn_message: info.last_turn_message.clone(),
                    turn_ended: info.turn_ended,
                    running_subagents: info.running_subs,
                    total_subagents: info.total_subs,
                    turn_count: info.turn_count,
                    diff_stat: raw.ws.diff_stat,
                    task_brief: raw.ws.task_brief.clone(),
                    overlap_files_count: raw.ws.overlap_files_count,
                    overlap_tooltip: raw.ws.overlap_tooltip.clone(),
                    ports_chip: raw.ws.ports_chip.clone(),
                    ports_tooltip: raw.ws.ports_tooltip.clone(),
                    lsp_errors: raw.ws.lsp_errors,
                });
            }
        }
        fleet_groups.push(BuiltRepoFleet {
            repo_key: repo_key.clone(),
            repo_name: repo_name.clone(),
            task_count,
            entries: group_entries,
        });
    }

    let needs_you_total = pending.len() + needs_input_items.len() + held_draft_items.len();

    let counts = HeaderCounts {
        needs_you: needs_you_total,
        agents: total_agents,
        working_agents,
        waits: waits.len(),
        running_subagents,
        finished_subagents,
        messages: messages.len(),
        repo_count,
        current_repo_label: current_repo_name.map(SharedString::from),
    };

    // Determine which sections are visible under `ui.filter`.
    let visible_sections: Vec<SectionKind> = [
        SectionKind::NeedsYou,
        SectionKind::Agents,
        SectionKind::Waits,
        SectionKind::Subagents,
        SectionKind::Messages,
    ]
    .into_iter()
    .filter(|&s| ui.filter.includes(s))
    .collect();

    let last_visible_section = visible_sections.last().copied();

    let mut running_subagent_instants = Vec::new();
    let mut bucketed_instants = Vec::new();
    let mut bucketed_systems = Vec::new();
    let mut has_spinners = false;

    let mut rows = Vec::with_capacity(
        1 + visible_sections.len() * 2
            + needs_you_total
            + total_agents
            + fleet_groups.len()
            + waits.len()
            + subagents.len()
            + messages.len(),
    );
    rows.push(ActivityRow::TopSpacer);

    let is_selected = |key: &RowKey| ui.selected.as_ref() == Some(key);

    // 1. Section 1: Needs You
    if ui.filter.includes(SectionKind::NeedsYou) {
        let is_last_section = last_visible_section == Some(SectionKind::NeedsYou);
        let collapsed = ui.collapsed_sections.contains(&SectionKind::NeedsYou);
        rows.push(ActivityRow::SectionHeader {
            section: SectionKind::NeedsYou,
            title: "Needs You",
            glyph: "bell-dot",
            badge_text: SharedString::from(needs_you_total.to_string()),
            collapsed,
            is_last_section,
        });
        if !collapsed {
            if needs_you_total == 0 {
                rows.push(ActivityRow::Empty {
                    section: SectionKind::NeedsYou,
                    message:
                        "No pending approvals, terminal prompts, held drafts, or tasks ready to finish.",
                    is_last_section,
                });
            } else {
                let mut emitted = 0usize;
                for item in pending {
                    let is_first = emitted == 0;
                    emitted += 1;
                    let is_last = emitted == needs_you_total;
                    match item {
                        InboxPendingItem::Request(req) => {
                            bucketed_instants.push(req.created_at);
                            let age = SharedString::from(format_elapsed(
                                now_instant
                                    .saturating_duration_since(req.created_at)
                                    .as_secs(),
                            ));
                            let selected = is_selected(&RowKey::PendingRequest(req.id));
                            rows.push(ActivityRow::PendingRequest {
                                req,
                                age,
                                selected,
                                is_first,
                                is_last,
                                is_last_section,
                            });
                        }
                        InboxPendingItem::FinishReady(fin) => {
                            let finish = CachedFinishItem::from(fin);
                            let selected = is_selected(&RowKey::PendingFinish(finish.view_id));
                            rows.push(ActivityRow::PendingFinish {
                                finish,
                                selected,
                                is_first,
                                is_last,
                                is_last_section,
                            });
                        }
                    }
                }
                for entry in needs_input_items {
                    let is_first = emitted == 0;
                    emitted += 1;
                    let is_last = emitted == needs_you_total;
                    bucketed_instants.push(entry.since);
                    let age = SharedString::from(format_state_duration(
                        now_instant.saturating_duration_since(entry.since).as_secs(),
                    ));
                    let selected = is_selected(&RowKey::NeedsInput(entry.terminal_id));
                    rows.push(ActivityRow::NeedsInput {
                        entry,
                        age,
                        selected,
                        is_first,
                        is_last,
                        is_last_section,
                    });
                }
                for entry in held_draft_items {
                    let is_first = emitted == 0;
                    emitted += 1;
                    let is_last = emitted == needs_you_total;
                    let selected = is_selected(&RowKey::HeldDraft(entry.terminal_id));
                    rows.push(ActivityRow::HeldDraft {
                        entry,
                        selected,
                        is_first,
                        is_last,
                        is_last_section,
                    });
                }
            }
        }
    }

    // 2. Section 2: Active Agents & Tasks (Fleet Topology)
    if ui.filter.includes(SectionKind::Agents) {
        let is_last_section = last_visible_section == Some(SectionKind::Agents);
        let collapsed = ui.collapsed_sections.contains(&SectionKind::Agents);
        let badge_text = if total_agents == 0 {
            SharedString::from("0")
        } else if working_agents > 0 {
            SharedString::from(format!("{working_agents} working · {total_agents} live"))
        } else {
            SharedString::from(format!("{total_agents} live"))
        };
        rows.push(ActivityRow::SectionHeader {
            section: SectionKind::Agents,
            title: "Active Agents & Tasks",
            glyph: "git-branch",
            badge_text,
            collapsed,
            is_last_section,
        });
        if !collapsed {
            if fleet_groups.is_empty() {
                rows.push(ActivityRow::Empty {
                    section: SectionKind::Agents,
                    message: "No active top-level coding agents in open workspaces.",
                    is_last_section,
                });
            } else {
                let show_repo_headers = fleet_groups.len() > 1
                    || fleet_groups
                        .first()
                        .is_some_and(|g| g.entries.len() > 1 || g.task_count > 0);
                let total_fleet_rows: usize = fleet_groups
                    .iter()
                    .map(|g| g.entries.len() + usize::from(show_repo_headers))
                    .sum();
                let mut emitted = 0usize;

                for group in fleet_groups {
                    if show_repo_headers {
                        let is_first = emitted == 0;
                        emitted += 1;
                        let is_last = emitted == total_fleet_rows;
                        rows.push(ActivityRow::FleetRepoHeader {
                            repo_key: group.repo_key,
                            repo_name: group.repo_name,
                            agent_count: group.entries.len(),
                            task_count: group.task_count,
                            is_first,
                            is_last,
                            is_last_section,
                        });
                    }
                    for entry in group.entries {
                        let is_first = emitted == 0;
                        emitted += 1;
                        let is_last = emitted == total_fleet_rows;
                        if entry.state == AgentState::Working {
                            has_spinners = true;
                        }
                        bucketed_instants.push(entry.since);
                        let state_age = SharedString::from(format_state_duration(
                            now_instant.saturating_duration_since(entry.since).as_secs(),
                        ));
                        let selected = is_selected(&RowKey::FleetAgent(entry.terminal_id));
                        let steering = ui.steering_terminal == Some(entry.terminal_id);
                        rows.push(ActivityRow::FleetAgent {
                            entry,
                            state_age,
                            selected,
                            steering,
                            is_first,
                            is_last,
                            is_last_section,
                        });
                    }
                }
            }
        }
    }

    // 3. Section 3: Active Waits
    if ui.filter.includes(SectionKind::Waits) {
        let is_last_section = last_visible_section == Some(SectionKind::Waits);
        let collapsed = ui.collapsed_sections.contains(&SectionKind::Waits);
        rows.push(ActivityRow::SectionHeader {
            section: SectionKind::Waits,
            title: "Active Waits",
            glyph: "clock",
            badge_text: SharedString::from(waits.len().to_string()),
            collapsed,
            is_last_section,
        });
        if !collapsed {
            if waits.is_empty() {
                rows.push(ActivityRow::Empty {
                    section: SectionKind::Waits,
                    message: "No agents are currently waiting on another agent.",
                    is_last_section,
                });
            } else {
                has_spinners = true;
                let len = waits.len();
                for (i, wait) in waits.into_iter().enumerate() {
                    let selected = is_selected(&RowKey::Wait(wait.wait_id));
                    rows.push(ActivityRow::Wait {
                        wait,
                        selected,
                        is_first: i == 0,
                        is_last: i + 1 == len,
                        is_last_section,
                    });
                }
            }
        }
    }

    // 4. Section 4: Subagents
    if ui.filter.includes(SectionKind::Subagents) {
        let is_last_section = last_visible_section == Some(SectionKind::Subagents);
        let collapsed = ui.collapsed_sections.contains(&SectionKind::Subagents);
        let badge_text = if subagents.is_empty() {
            SharedString::from("0")
        } else {
            SharedString::from(format!(
                "{running_subagents} running · {finished_subagents} finished"
            ))
        };
        rows.push(ActivityRow::SectionHeader {
            section: SectionKind::Subagents,
            title: "Subagents",
            glyph: "bot",
            badge_text,
            collapsed,
            is_last_section,
        });
        if !collapsed {
            if subagents.is_empty() {
                rows.push(ActivityRow::Empty {
                    section: SectionKind::Subagents,
                    message: "No subagents have been launched in open workspaces.",
                    is_last_section,
                });
            } else {
                let len = subagents.len();
                for (i, entry) in subagents.into_iter().enumerate() {
                    let duration_label = if entry.running {
                        has_spinners = true;
                        running_subagent_instants.push(entry.started);
                        SharedString::from(format_running_subagent_duration(
                            now_instant
                                .saturating_duration_since(entry.started)
                                .as_secs(),
                        ))
                    } else {
                        // Finished subagents show frozen actual run duration and
                        // NEVER enter `running_subagent_instants` or `bucketed_instants`!
                        let end = entry.finished.unwrap_or(now_instant);
                        SharedString::from(format_finished_subagent_duration(
                            end.saturating_duration_since(entry.started),
                        ))
                    };
                    let key_pair = (entry.parent_id, entry.subagent_id.clone());
                    let expanded = ui.expanded_subagents.contains(&key_pair);
                    let selected = is_selected(&RowKey::Subagent(key_pair.0, key_pair.1));
                    rows.push(ActivityRow::Subagent {
                        entry,
                        duration_label,
                        expanded,
                        selected,
                        is_first: i == 0,
                        is_last: i + 1 == len,
                        is_last_section,
                    });
                }
            }
        }
    }

    // 5. Section 5: Inter-Agent Messages
    if ui.filter.includes(SectionKind::Messages) {
        let is_last_section = last_visible_section == Some(SectionKind::Messages);
        let collapsed = ui.collapsed_sections.contains(&SectionKind::Messages);
        rows.push(ActivityRow::SectionHeader {
            section: SectionKind::Messages,
            title: "Inter-Agent Messages",
            glyph: "inbox",
            badge_text: SharedString::from(messages.len().to_string()),
            collapsed,
            is_last_section,
        });
        if !collapsed {
            if messages.is_empty() {
                rows.push(ActivityRow::Empty {
                    section: SectionKind::Messages,
                    message: "No inter-agent messages in this session or saved repository history.",
                    is_last_section,
                });
            } else {
                let len = messages.len();
                for (i, msg) in messages.into_iter().enumerate() {
                    bucketed_systems.push(msg.sent);
                    let age = SharedString::from(format_elapsed(
                        now_system
                            .duration_since(msg.sent)
                            .unwrap_or_default()
                            .as_secs(),
                    ));
                    let expanded = ui.expanded_messages.contains(&msg.key);
                    let selected = is_selected(&RowKey::Message(msg.key.clone()));
                    rows.push(ActivityRow::Message {
                        msg,
                        age,
                        expanded,
                        selected,
                        is_first: i == 0,
                        is_last: i + 1 == len,
                        is_last_section,
                    });
                }
            }
        }
    }

    let actionable: Vec<(usize, RowKey)> = rows
        .iter()
        .enumerate()
        .filter_map(|(ix, row)| row.row_key().map(|k| (ix, k)))
        .collect();

    SnapshotState {
        revision,
        counts,
        rows,
        actionable,
        has_spinners,
        running_subagent_instants,
        bucketed_instants,
        bucketed_systems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_workspace_is_excluded_from_repo_count_unless_running_live_agent() {
        assert!(!should_count_workspace_repo(Kind::Scratch, false));
        assert!(should_count_workspace_repo(Kind::Scratch, true));
        assert!(should_count_workspace_repo(Kind::Folder, false));
        assert!(should_count_workspace_repo(Kind::Folder, true));
    }

    #[test]
    fn scratch_and_nested_roots_assign_lsp_errors_only_to_deepest_folder_workspace() {
        let home = Path::new("/home/user");
        let outer = Path::new("/home/user/code/monorepo");
        let inner = Path::new("/home/user/code/monorepo/packages/web");
        let worktree = Path::new("/home/user/code/monorepo.worktrees/task-1");
        let folder_roots = vec![outer, inner, worktree];

        let errors = vec![
            "/home/user/code/monorepo/src/lib.rs".to_string(),
            "/home/user/code/monorepo/packages/web/app.ts".to_string(),
            "/home/user/code/monorepo.worktrees/task-1/src/lib.rs".to_string(),
            "/home/user/other/stray.rs".to_string(),
        ];

        // Scratch ($HOME) always reports 0 errors!
        assert_eq!(
            count_lsp_errors_for_root(home, true, &folder_roots, &errors),
            0
        );
        // Outer repo gets only its direct error (not inner `packages/web` or `.worktrees/task-1`)!
        assert_eq!(
            count_lsp_errors_for_root(outer, false, &folder_roots, &errors),
            1
        );
        // Nested folder workspace gets its own error!
        assert_eq!(
            count_lsp_errors_for_root(inner, false, &folder_roots, &errors),
            1
        );
        // Linked task worktree gets its own error!
        assert_eq!(
            count_lsp_errors_for_root(worktree, false, &folder_roots, &errors),
            1
        );
    }
}
