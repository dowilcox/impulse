//! Reads one window's agents, requests, waits and messages into `Facts`,
//! with what's read from files cached by when they were written.
//!
//! Always outside `render()`, so that reading terminals, the workbench and
//! the stores never makes a view depend on them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Instant, SystemTime};

use gpui_kit::App;
use impulse_kit::agents::cleared_replies;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::task_messages::{self, SavedReply};
use impulse_kit::git::ended_tasks::{self, EndedTask};
use impulse_kit::git::task_registry::{self, TaskRegistry};
use impulse_kit::problems::Severity;

use super::model::{clean_task_brief, hydrate_messages, MessageEntry};
use super::rows::{
    AgentEntry, AppRunnerEntry, Facts, FinishEntry, SubagentEntry, WorkspaceEntry,
    WorkspaceFilterOption,
};
use crate::agents::messages::{self as agent_messages, ActivitySnapshot};
use crate::git::repository_state::RepositoryStore;
use crate::workbench::workspace::{Kind, Surface, Workspace};
use crate::workbench::Workbench;

/// A file read again only when it was written since.
struct ByTime<T> {
    kept: HashMap<String, (Option<SystemTime>, Rc<T>)>,
}

impl<T> Default for ByTime<T> {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
        }
    }
}

impl<T: Default> ByTime<T> {
    fn get(&mut self, key: &str, path: &Path, load: impl FnOnce() -> T) -> Rc<T> {
        let written = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Some((at, kept)) = self.kept.get(key) {
            if *at == written {
                return kept.clone();
            }
        }
        let loaded = Rc::new(if written.is_some() {
            load()
        } else {
            T::default()
        });
        self.kept.insert(key.to_string(), (written, loaded.clone()));
        loaded
    }
}

/// What's kept from one reading to the next: the messages by their
/// revision (a subagent's tool use comes 20 times a second and changes
/// none), and the repositories' files by when they were written.
#[derive(Default)]
pub(crate) struct ActivityCache {
    mailbox: Option<(u64, Rc<ActivitySnapshot>)>,
    replies: ByTime<Vec<SavedReply>>,
    registries: ByTime<TaskRegistry>,
    cleared: ByTime<HashSet<String>>,
    ended: ByTime<Vec<EndedTask>>,
    /// Finished messages cleared in this run that no saved reply stands
    /// for (declined ones, notes), by id.
    cleared_live: HashSet<String>,
    /// First-seen timestamp for each live `(workspace_id, port)` so App Runner
    /// entries display real elapsed uptime.
    port_started: HashMap<(u64, u16), Instant>,
}

/// Records first-seen timestamps for every currently listening `(workspace_id, port)`
/// and drops ports that are no longer listening.
pub(crate) fn track_port_starts(
    port_started: &mut HashMap<(u64, u16), Instant>,
    live_ports: &[(u64, u16)],
    now: Instant,
) {
    let live: HashSet<(u64, u16)> = live_ports.iter().copied().collect();
    for &key in live_ports {
        port_started.entry(key).or_insert(now);
    }
    port_started.retain(|key, _| live.contains(key));
}

impl ActivityCache {
    fn mailbox(&mut self, revision: u64, cx: &App) -> Rc<ActivitySnapshot> {
        if let Some((at, kept)) = &self.mailbox {
            if *at == revision {
                return kept.clone();
            }
        }
        let read = Rc::new(agent_messages::activity_snapshot(cx));
        self.mailbox = Some((revision, read.clone()));
        read
    }

    fn registry(&mut self, common: &str) -> Rc<TaskRegistry> {
        let path = Path::new(common).join("impulse").join("tasks.json");
        self.registries
            .get(common, &path, || TaskRegistry::load(common))
    }

    /// The repository's saved replies, each with whether it's hidden.
    fn replies(&mut self, common: &str) -> Vec<(SavedReply, bool)> {
        let path = task_messages::saved_replies_path(common);
        let replies = self.replies.get(common, Path::new(&path), || {
            task_messages::saved_replies(common)
        });
        if replies.is_empty() {
            return Vec::new();
        }
        let path = cleared_replies::path(common);
        let cleared = self
            .cleared
            .get(common, Path::new(&path), || cleared_replies::load(common));
        let path = Path::new(common).join("impulse").join("ended-tasks.json");
        let ended = self.ended.get(common, &path, || ended_tasks::load(common));
        replies
            .iter()
            .map(|reply| {
                let hidden = cleared.contains(&cleared_replies::key(reply))
                    || cleared_replies::is_from_archived_task(reply, &ended);
                (reply.clone(), hidden)
            })
            .collect()
    }

    /// Hide these finished messages: saved replies for good, the rest for
    /// this run, which is as long as they last. What couldn't be saved
    /// comes back as the error.
    pub(crate) fn clear(&mut self, messages: &[MessageEntry]) -> Result<(), std::io::Error> {
        let mut saved: HashMap<&str, Vec<String>> = HashMap::new();
        for message in messages {
            match (&message.saved_key, &message.repo_key) {
                (Some(key), Some(repo)) => {
                    saved.entry(repo.as_str()).or_default().push(key.clone())
                }
                _ => {
                    self.cleared_live.insert(message.id.clone());
                }
            }
        }
        let mut result = Ok(());
        for (repo, keys) in saved {
            if let Err(error) = cleared_replies::clear(repo, keys) {
                result = Err(error);
            }
            // Written twice within the file system's clock tick, it would
            // look unchanged.
            self.cleared.kept.remove(repo);
        }
        result
    }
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

/// The files with errors in the window's open workspaces.
fn error_paths(workbench: &Workbench, cx: &App) -> Vec<String> {
    let problems = workbench.problems.read(cx);
    if problems.counts().errors == 0 {
        return Vec::new();
    }
    problems
        .all()
        .into_iter()
        .filter(|p| p.severity == Severity::Error)
        .map(|p| p.path)
        .collect()
}

/// The repository a workspace belongs to: its key and its name.
fn repository_of(workspace: &Workspace, canonical: &str) -> (String, String) {
    (
        workspace
            .task
            .common_dir
            .clone()
            .unwrap_or_else(|| canonical.to_string()),
        workspace
            .task
            .repository_name()
            .unwrap_or_else(|| workspace.name()),
    )
}

/// Which files are also changed elsewhere, how many and where.
fn overlaps_of(workspace: &Workspace, canonical: &str) -> (usize, String) {
    let pairs = &workspace.task.overlaps;
    let files: HashSet<&String> = pairs.iter().flat_map(|p| &p.files).collect();
    let others = pairs
        .iter()
        .map(|pair| {
            let n = pair.files.len();
            format!(
                "{n} file{} also changed in {}",
                if n == 1 { "" } else { "s" },
                pair.other(canonical).name
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (files.len(), others)
}

pub(crate) fn read(workbench: &Workbench, cache: &mut ActivityCache, cx: &App) -> Facts {
    let revision = agent_messages::activity_view_revision();
    let mailbox = cache.mailbox(revision.0, cx);
    let mut facts = Facts::default();

    if let Some(active) = workbench.workspaces.get(workbench.active) {
        let canonical = task_registry::canonical(&active.root.to_string_lossy());
        let (key, name) = repository_of(active, &canonical);
        facts.current_repo = Some(key);
        facts.current_repo_name = Some(name);
    }

    let errors = error_paths(workbench, cx);
    let folders: Vec<&Path> = workbench
        .workspaces
        .iter()
        .filter(|w| w.kind != Kind::Scratch)
        .map(|w| w.root.as_path())
        .collect();
    let mut repositories: HashSet<String> = HashSet::new();
    let mut common_dirs: Vec<String> = Vec::new();
    // Every terminal of the window, with an agent or without.
    let mut panes: HashMap<String, String> = HashMap::new();
    let mut finish_workspaces: HashMap<gpui_kit::EntityId, u64> = HashMap::new();
    let mut live_ports: Vec<(u64, u16)> = Vec::new();
    let now = Instant::now();

    for workspace in &workbench.workspaces {
        let canonical = task_registry::canonical(&workspace.root.to_string_lossy());
        let (repo_key, repo_name) = repository_of(workspace, &canonical);
        let is_folder = workspace.kind != Kind::Scratch;
        let ws_name = workspace.name();
        facts.open_workspaces.push(WorkspaceFilterOption {
            id: workspace.id,
            name: ws_name.clone(),
        });
        facts
            .workspace_roots
            .insert(workspace.id, canonical.clone());
        if is_folder {
            facts
                .workspace_names
                .entry(canonical.clone())
                .or_insert_with(|| ws_name.clone());
        }
        let mut requested_from = None;
        if let Some(common) = &workspace.task.common_dir {
            if !common_dirs.contains(common) {
                common_dirs.push(common.clone());
            }
            requested_from = cache
                .registry(common)
                .record_for_path(&canonical)
                .and_then(|record| record.requested_from.as_deref())
                .map(task_registry::canonical);
        }
        for surface in workspace.all_surfaces() {
            if let Surface::TaskFinish(view) = surface {
                finish_workspaces.insert(view.entity_id(), workspace.id);
            }
        }
        let mut entry: Option<WorkspaceEntry> = None;
        for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
            let id = terminal.entity_id();
            let view = terminal.read(cx);
            let tracker = &view.agent;
            panes.insert(tracker.id.clone(), repo_key.clone());
            facts
                .pane_workspaces
                .insert(tracker.id.clone(), workspace.id);
            let Some(state) = tracker.state().filter(|s| *s != AgentState::Exited) else {
                continue;
            };
            let agent_name = tracker
                .agent
                .as_ref()
                .map(|a| a.display_name.clone())
                .unwrap_or_default();
            let entry = entry.get_or_insert_with(|| {
                let (overlaps, overlaps_with) = overlaps_of(workspace, &canonical);
                WorkspaceEntry {
                    id: workspace.id,
                    name: ws_name.clone(),
                    root: workspace.root.clone(),
                    canonical_root: canonical.clone(),
                    trusted: workbench.trust.is_trusted(&canonical),
                    branch: workspace.branch.clone(),
                    repo_key: repo_key.clone(),
                    repo_name: repo_name.clone(),
                    is_task: workspace.task.is_task,
                    requested_from: requested_from.clone(),
                    brief: workspace
                        .task
                        .brief
                        .as_deref()
                        .and_then(clean_task_brief)
                        .map(str::to_string),
                    diff_stat: is_folder
                        .then(|| RepositoryStore::summary_existing(&workspace.root, cx))
                        .flatten()
                        .filter(|s| s.added > 0 || s.removed > 0)
                        .map(|s| (s.added, s.removed)),
                    overlaps,
                    overlaps_with,
                    ports: workspace
                        .ports
                        .iter()
                        .map(|p| format!(":{} {}", p.port, p.process))
                        .collect::<Vec<_>>()
                        .join(", "),
                    listening_ports: workspace.ports.clone(),
                    errors: count_lsp_errors_for_root(
                        &workspace.root,
                        !is_folder,
                        &folders,
                        &errors,
                    ),
                }
            });
            facts.agents.push(AgentEntry {
                terminal: id,
                pane: tracker.id.clone(),
                agent_name: agent_name.clone(),
                state,
                since: tracker.machine.since(),
                held_from: agent_messages::held_for_draft(&tracker.id),
                asks: tracker.last_permission_detail.clone(),
                requested_tool: tracker.requested_tool().map(str::to_owned),
                status_message: tracker
                    .status_message
                    .clone()
                    .or_else(|| tracker.subagents.summary()),
                last_tool: tracker.last_tool.clone(),
                last_message: tracker.last_turn_message.clone().map(Into::into),
                turn_ended: tracker.turn_ended_label(),
                turn_count: crate::agents::checkpoints::turns(&tracker.id).len(),
                workspace: entry.clone(),
            });
            for subagent in tracker.subagents.all() {
                facts.subagents.push(SubagentEntry {
                    parent: id,
                    id: subagent.id.clone(),
                    parent_name: agent_name.clone(),
                    label: subagent.label(),
                    role: subagent.agent_type.clone(),
                    last_tool: subagent.last_tool.clone(),
                    running: subagent.is_running(),
                    started: subagent.started,
                    finished: subagent.finished,
                    worktree: subagent
                        .worktree
                        .clone()
                        .filter(|folder| Path::new(folder).is_dir()),
                    edits_shared_checkout: subagent.edits_shared_checkout(),
                    awaits_report: subagent.awaits_report(),
                    result: subagent.result.clone(),
                });
            }
        }
        let has_agent = entry.is_some();
        for port in &workspace.ports {
            live_ports.push((workspace.id, port.port));
            let started = *cache
                .port_started
                .entry((workspace.id, port.port))
                .or_insert(now);
            facts.app_runners.push(AppRunnerEntry {
                workspace_id: workspace.id,
                workspace_name: ws_name.clone(),
                canonical_root: canonical.clone(),
                repo_key: repo_key.clone(),
                repo_name: repo_name.clone(),
                is_task: workspace.task.is_task,
                requested_from: requested_from.clone(),
                port: port.port,
                pid: port.pid,
                process: port.process.clone(),
                has_agent: workspace.is_agent_port(port.port),
                started,
            });
        }
        if should_count_workspace_repo(workspace.kind, has_agent || !workspace.ports.is_empty()) {
            repositories.insert(repo_key);
        }
    }
    track_port_starts(&mut cache.port_started, &live_ports, now);
    facts.repositories = repositories.len();
    facts
        .subagents
        .sort_by_key(|s| std::cmp::Reverse(s.started));

    facts.requests = workbench.agent_requests.summaries();
    facts.finishes = workbench
        .finish_ready_items(cx)
        .into_iter()
        .map(|item| {
            let workspace_id = finish_workspaces.get(&item.view.entity_id()).copied();
            let mut finish = FinishEntry::from(item);
            finish.workspace_id = workspace_id;
            finish
        })
        .collect();

    facts.waits = mailbox
        .waits
        .iter()
        .filter(|w| panes.contains_key(&w.waiter_pane))
        .cloned()
        .collect();

    // Messages to or from this window's terminals, and the replies its
    // repositories saved.
    let live: Vec<_> = mailbox
        .messages
        .iter()
        .filter(|m| panes.contains_key(&m.sender_pane) || panes.contains_key(&m.target_pane))
        .cloned()
        .collect();
    let mut saved: Vec<SavedReply> = Vec::new();
    // Each reply's repository, and whether it's hidden.
    let mut places: HashMap<String, (String, bool)> = HashMap::new();
    for common in &common_dirs {
        for (reply, hidden) in cache.replies(common) {
            places.insert(cleared_replies::key(&reply), (common.clone(), hidden));
            saved.push(reply);
        }
    }
    facts.messages = hydrate_messages(&live, &saved, &facts.workspace_names);
    for message in &mut facts.messages {
        match message.saved_key.as_ref().and_then(|key| places.get(key)) {
            Some((repo, hidden)) => {
                message.repo_key = Some(repo.clone());
                message.hidden = *hidden;
            }
            None => {
                message.repo_key = panes
                    .get(&message.target_pane)
                    .or_else(|| panes.get(&message.sender_pane))
                    .cloned();
                message.hidden = cache.cleared_live.contains(&message.id);
            }
        }
    }
    facts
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

    #[test]
    fn track_port_starts_keeps_first_seen_and_prunes_stopped_ports() {
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(30);
        let t2 = t0 + std::time::Duration::from_secs(90);
        let mut started = HashMap::new();

        track_port_starts(&mut started, &[(1, 3000), (2, 5173)], t0);
        assert_eq!(started.get(&(1, 3000)), Some(&t0));
        assert_eq!(started.get(&(2, 5173)), Some(&t0));

        // Port (1, 3000) stays alive (keeps t0), (2, 5173) stops, (2, 8080) starts at t1.
        track_port_starts(&mut started, &[(1, 3000), (2, 8080)], t1);
        assert_eq!(started.get(&(1, 3000)), Some(&t0));
        assert_eq!(started.get(&(2, 5173)), None);
        assert_eq!(started.get(&(2, 8080)), Some(&t1));

        // If (2, 5173) restarts later at t2, it gets a fresh t2 timestamp.
        track_port_starts(&mut started, &[(1, 3000), (2, 5173)], t2);
        assert_eq!(started.get(&(1, 3000)), Some(&t0));
        assert_eq!(started.get(&(2, 5173)), Some(&t2));
        assert_eq!(started.get(&(2, 8080)), None);
    }
}
