//! The agent side of the control socket (the Swift `ControlCommands`'
//! `hook`, `status` and `notify`, `AgentWorkspaceCommands`' `turns` and
//! `blocks`, and `TaskAwareness`' hook replies): what an agent's hooks
//! report about it, `impulse status`, its turns, the terminals' command
//! blocks, and what Impulse answers Claude Code's hooks, the opencode
//! plugin and the Pi extension (Pi's and Oh My Pi's) with, letting agents
//! see each other: a
//! summary of the repository's other workspaces when a session starts, a
//! note when it edits a file another workspace changes, a question before it
//! merges a branch a task is still working on, and dependency files that
//! changed under it; and Pi whether to trust a folder as Impulse does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, AppContext as _, Context, Entity, Window};
use impulse_kit::agents::event_log::{
    read_last_turn, truncate_cleanly, AgentEventKind, SavedLastTurn,
};
use impulse_kit::agents::hook_events::{self, Reply};
use impulse_kit::agents::hook_installer;
use impulse_kit::agents::state_machine::{AgentHook, AgentState};
use impulse_kit::agents::task_messages::TurnEnd;
use impulse_kit::git::task_overlap::Changes;
use impulse_kit::git::task_registry::{self, TaskRecord};
use impulse_kit::project::dependency_changes::{self, Move};
use impulse_protocol::agent_tools::{
    hook_reply, Block, BlockList, BlockOutput, TaskListing, Terminal, TurnList, Workspace,
};
use impulse_protocol::control::{ControlRequest, ControlResponse};

use crate::settings_store::SettingsStore;
use crate::terminal_view::TerminalView;
use crate::toasts::Toast;
use crate::workbench::Workbench;
use crate::workspace::{Kind, Surface};

type Answer = std::rc::Rc<dyn Fn(ControlResponse)>;

fn repo_root(path: &str) -> Option<String> {
    impulse_git::branches::repo_root(path).map(|r| r.trim_end_matches('/').to_string())
}

fn name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// The agents in folder workspaces at `folder`, in every window.
pub fn agents_in_folder(folder: &str, cx: &App) -> Vec<(String, AgentState)> {
    agent_terminals_in_folder(folder, None, cx)
        .into_iter()
        .map(|(_, name, state)| (name, state))
        .collect()
}

impl Workbench {
    /// The names of the agents working in `folder`, in every window, but
    /// the one in the terminal `excluding`. From inside this window's
    /// update, which it reads from `self`.
    pub(crate) fn working_agents_in(
        &self,
        folder: &str,
        excluding: Option<gpui_kit::EntityId>,
        cx: &Context<Self>,
    ) -> Vec<String> {
        agent_terminals_in_folder(folder, Some((cx.entity_id(), self)), cx)
            .into_iter()
            .filter(|(id, _, state)| *state == AgentState::Working && Some(*id) != excluding)
            .map(|(_, name, _)| name)
            .collect()
    }
}

/// The agents in folder workspaces at `folder`, with their terminals.
/// `current`: a window being updated, which can't be read from the app.
fn agent_terminals_in_folder(
    folder: &str,
    current: Option<(gpui_kit::EntityId, &Workbench)>,
    cx: &App,
) -> Vec<(gpui_kit::EntityId, String, AgentState)> {
    let folder = task_registry::canonical(folder);
    let mut agents = Vec::new();
    for (workbench, _) in crate::session::workbenches(cx) {
        let workbench = match current {
            Some((id, current)) if id == workbench.entity_id() => current,
            _ => workbench.read(cx),
        };
        for workspace in &workbench.workspaces {
            if workspace.kind != Kind::Folder
                || task_registry::canonical(&workspace.root.to_string_lossy()) != folder
            {
                continue;
            }
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                let tracker = &terminal.read(cx).agent;
                if let (Some(agent), Some(state)) = (&tracker.agent, tracker.state()) {
                    agents.push((terminal.entity_id(), agent.display_name.clone(), state));
                }
            }
        }
    }
    agents
}

fn busy(state: AgentState) -> bool {
    matches!(state, AgentState::Working | AgentState::NeedsInput)
}

pub(crate) fn describe(state: AgentState) -> &'static str {
    match state {
        AgentState::Working => "working",
        AgentState::NeedsInput => "needs input",
        AgentState::Done => "finished",
        _ => "idle",
    }
}

// MARK: The repository's workspaces

/// The repository's workspaces as `impulse tasks` shows them, from the
/// point of view of the workspace at `cwd`, agents not yet filled in. Off
/// the main thread; `None` outside a repository.
pub fn build_listing(cwd: &str) -> Option<TaskListing> {
    build_listing_of(cwd, cwd)
}

/// `build_listing` for the repository at `place`, seen from the workspace
/// at `caller`, which may be in another repository: then none is the
/// caller's and none shares its files.
pub fn build_listing_of(place: &str, caller: &str) -> Option<TaskListing> {
    let main = crate::tasks::main_checkout_root(&repo_root(place)?);
    let common = impulse_git::branches::common_git_directory(&main)?;
    let caller = repo_root(caller)
        .map(|root| task_registry::canonical(&root))
        .unwrap_or_default();
    let tasks = crate::tasks::registry(&main)
        .map(|r| r.tasks)
        .unwrap_or_default();
    let snapshots = crate::tasks::repository_snapshots(&main, &tasks, Some(&caller));
    let trusted = crate::workbench_trust::is_trusted(&main);
    let changes = crate::tasks::changes(&main, &tasks, &snapshots, trusted);
    // The task's own env file (its ports and values) is no overlap.
    let env_file = crate::tasks::project_config(&main)
        .map(|c| c.env_file)
        .unwrap_or_default();
    let caller_files = changes
        .iter()
        .find(|c| c.path == caller)
        .map(|c| c.files.clone())
        .unwrap_or_default();
    let shared = |path: &str| -> Vec<String> {
        if path == caller {
            return Vec::new();
        }
        changes
            .iter()
            .find(|c| c.path == path)
            .map(|c| {
                c.files
                    .intersection(&caller_files)
                    .filter(|f| **f != env_file)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    let main_path = task_registry::canonical(&main);
    let main_snapshot = snapshots.get(&main_path);
    let tracked = main_snapshot.as_ref().is_some_and(|s| s.upstream.is_some());
    let mut workspaces = vec![Workspace {
        name: name_of(&main),
        path: main_path.clone(),
        branch: main_snapshot.as_ref().and_then(|s| s.branch.clone()),
        head: main_snapshot.as_ref().and_then(|s| s.head_oid.clone()),
        is_main_checkout: true,
        is_caller: main_path == caller,
        uncommitted: main_snapshot
            .as_ref()
            .map_or(0, |s| s.changed_file_count() as i64),
        ahead: tracked.then(|| main_snapshot.as_ref().map_or(0, |s| s.ahead as i64)),
        behind: tracked.then(|| main_snapshot.as_ref().map_or(0, |s| s.behind as i64)),
        shared_with_caller: shared(&main_path),
        ..Default::default()
    }];
    for task in &tasks {
        let path = task_registry::canonical(&task.path);
        let branch = format!("refs/heads/{}", task.branch);
        let counts = task
            .base_ref()
            .and_then(|base| impulse_git::operations::ahead_behind(&branch, &base, &main));
        let name = name_of(&task.path);
        let brief = impulse_kit::agents::task_requests::read_brief(&name, &common)
            .and_then(|b| impulse_kit::agents::task_requests::brief_summary(&b, 120));
        let saved_turn = read_last_turn(&common, &name);
        workspaces.push(Workspace {
            name,
            path: path.clone(),
            branch: Some(task.branch.clone()),
            base: task.base_ref(),
            head: impulse_git::scoped_diff::resolve_commit(&main, &branch),
            is_main_checkout: false,
            is_caller: path == caller,
            uncommitted: snapshots
                .get(&path)
                .map_or(0, |s| s.changed_file_count() as i64),
            ahead: counts.map(|(ahead, _)| ahead as i64),
            behind: counts.map(|(_, behind)| behind as i64),
            shared_with_caller: shared(&path),
            created_by: task.created_by.clone(),
            requested_by: task.requested_by.clone(),
            brief,
            last_message: saved_turn
                .as_ref()
                .and_then(|s| s.last_message.as_deref())
                .map(|m| truncate_cleanly(m, 500)),
            turn_ended: saved_turn.as_ref().and_then(|s| s.turn_ended.clone()),
            last_tool: saved_turn.as_ref().and_then(|s| s.last_tool.clone()),
            ..Default::default()
        });
    }
    Some(TaskListing {
        repository: name_of(&main),
        workspaces,
    })
}

/// The listing's agents, from the windows' terminals.
pub fn fill_agents(listing: &mut TaskListing, cx: &App) {
    struct LiveAgentTelemetry {
        name: String,
        state: AgentState,
        requested_tool: Option<String>,
        last_tool: Option<String>,
        turn_ended: Option<String>,
        last_message: Option<String>,
    }

    for workspace in &mut listing.workspaces {
        let folder = task_registry::canonical(&workspace.path);
        let mut live: Vec<LiveAgentTelemetry> = Vec::new();
        for (workbench, _) in crate::session::workbenches(cx) {
            let workbench = workbench.read(cx);
            for ws in &workbench.workspaces {
                if ws.kind != Kind::Folder
                    || task_registry::canonical(&ws.root.to_string_lossy()) != folder
                {
                    continue;
                }
                for terminal in ws.all_surfaces().filter_map(Surface::terminal) {
                    let tracker = &terminal.read(cx).agent;
                    if let (Some(agent), Some(state)) = (&tracker.agent, tracker.state()) {
                        live.push(LiveAgentTelemetry {
                            name: agent.display_name.clone(),
                            state,
                            requested_tool: tracker.requested_tool().map(String::from),
                            last_tool: tracker.last_tool.clone(),
                            turn_ended: tracker.turn_ended_label().map(String::from),
                            last_message: tracker
                                .last_turn_message
                                .as_deref()
                                .map(|m| truncate_cleanly(m, 500)),
                        });
                    }
                }
            }
        }
        let chosen = live
            .iter()
            .find(|a| a.state == AgentState::NeedsInput)
            .or_else(|| live.iter().find(|a| busy(a.state)))
            .or_else(|| live.first());
        workspace.agent = chosen.map(|a| a.name.clone());
        workspace.agent_state = chosen.map(|a| describe(a.state).to_string());
        if let Some(chosen) = chosen {
            workspace.needs_input = chosen.state == AgentState::NeedsInput;
            workspace.requested_tool = chosen.requested_tool.clone();
            if chosen.last_tool.is_some() {
                workspace.last_tool = chosen.last_tool.clone();
            }
            if chosen.turn_ended.is_some() {
                workspace.turn_ended = chosen.turn_ended.clone();
            }
            if chosen.last_message.is_some() {
                workspace.last_message = chosen.last_message.clone();
            }
        }
    }
}

// MARK: Hook replies

/// "src/page.tsx is also changed in the task interia-upgrade, where
/// Claude Code is working": the text, given the repository's workspaces'
/// changes and the agents in each.
pub fn shared_file_note(
    relative: &str,
    me: &str,
    changes: &[Changes],
    agents: impl Fn(&str) -> Vec<(String, AgentState)>,
) -> Option<String> {
    let others: Vec<&Changes> = changes
        .iter()
        .filter(|c| c.path != me && c.files.contains(relative))
        .collect();
    if others.is_empty() {
        return None;
    }
    let described: Vec<String> = others
        .iter()
        .map(|other| {
            // The main checkout comes first in the list.
            let is_main = changes.first().map(|c| &c.path) == Some(&other.path);
            let mut text = if is_main {
                format!("the main checkout ({})", other.name)
            } else {
                format!("the task {}", other.name)
            };
            if let Some((name, state)) = agents(&other.path).into_iter().find(|(_, s)| busy(*s)) {
                text += &format!(
                    ", where {name} is {}",
                    if state == AgentState::Working {
                        "working"
                    } else {
                        "waiting for input"
                    }
                );
            }
            text
        })
        .collect();
    Some(format!(
        "Impulse: {relative} is also changed in {}. Two workspaces changing the same file will conflict when merged: keep your changes there focused, or check with the user.",
        described.join(" and ")
    ))
}

/// Which dependency files came with a change, and what to run. The
/// project's `[on_change]` commands are named only from settings the user
/// trusts (`rules`): an untrusted file's text mustn't reach the agent as
/// Impulse's advice.
pub fn dependency_note(
    changed: &[String],
    rules: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let matched = dependency_changes::matches(rules, changed);
    let known = dependency_changes::known_changed(changed);
    if matched.is_empty() && known.is_empty() {
        return None;
    }
    let files: BTreeSet<String> = matched
        .iter()
        .map(|(file, _)| file.clone())
        .chain(known)
        .collect();
    let files = files.into_iter().collect::<Vec<_>>().join(", ");
    if !matched.is_empty() {
        let commands: Vec<&str> = matched.iter().map(|(_, c)| c.as_str()).collect();
        return Some(format!(
            "Impulse: that changed {files}. Bring the dependencies up to date before running tests: {}",
            commands.join(" && ")
        ));
    }
    Some(format!(
        "Impulse: that changed {files}. Reinstall dependencies (or rebuild images) before running tests."
    ))
}

/// The files the agent's own git command changed when it moved HEAD (just
/// now). Off the main thread.
fn dependency_change(cwd: &str) -> Option<(String, Vec<String>)> {
    let root = repo_root(cwd)?;
    let head_move = impulse_git::operations::last_head_move(&root)?;
    let age = SystemTime::now()
        .duration_since(head_move.time)
        .unwrap_or_default();
    if age > Duration::from_secs(120)
        || dependency_changes::move_of(&head_move.subject) == Move::OwnCommit
    {
        return None;
    }
    let trusted = crate::workbench_trust::is_trusted(&root);
    let changed =
        impulse_git::operations::changed_paths(&head_move.from, &head_move.to, &root, trusted);
    Some((root, changed))
}

/// A task with `branch` checked out, still moving: what to ask before
/// merging it (`agents`: the busy agents in it).
pub(crate) fn merge_question(
    branch: &str,
    path: &str,
    commit: &str,
    uncommitted: usize,
    last_commit: Option<SystemTime>,
    agents: &[(String, AgentState)],
) -> Option<String> {
    if agents.is_empty() && uncommitted == 0 {
        return None;
    }
    let task = name_of(path);
    let mut what = match agents.first() {
        Some((name, state)) => format!(
            "{name} is {} in the {task} task",
            if *state == AgentState::Working {
                "working"
            } else {
                "waiting for input"
            }
        ),
        None => format!(
            "The {task} task has {uncommitted} uncommitted file{}",
            if uncommitted == 1 { "" } else { "s" }
        ),
    };
    if let Some(last) = last_commit {
        what += &format!(", and its last commit was {}", relative_time(last));
    }
    let short: String = commit.chars().take(7).collect();
    Some(format!(
        "{branch} is still being worked on: {what}. Merge {short} anyway? Anything committed to {branch} after it won't be included."
    ))
}

/// "3 minutes ago", as the Swift full-style relative formatter says it.
fn relative_time(date: SystemTime) -> String {
    let seconds = SystemTime::now()
        .duration_since(date)
        .unwrap_or_default()
        .as_secs();
    let (count, unit) = match seconds {
        0..=59 => (seconds, "second"),
        60..=3599 => (seconds / 60, "minute"),
        3600..=86_399 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// The MCP tools the settings turn off.
pub fn disabled_mcp_tools(settings: &impulse_kit::settings::Settings) -> Vec<&'static str> {
    let mut off = Vec::new();
    if settings.agent_task_creation == "off" {
        off.push("create_task");
    }
    if settings.agent_tool_terminal_output == "off" {
        off.extend(["list_command_blocks", "get_block_output"]);
    }
    if settings.agent_task_messages == "off" {
        off.extend(["send_to_task", "get_task_reply"]);
    }
    if settings.agent_task_notifications == "off" {
        off.push("subscribe_task");
    }
    if settings.agent_workspaces == "off" {
        off.extend(["open_workspace", "close_workspace"]);
    }
    if settings.agent_terminal_commands == "off" {
        off.extend(["open_terminal", "close_terminal"]);
    }
    off
}

impl Workbench {
    /// The agent commands of the control socket; false for any other.
    pub(crate) fn handle_agent_control(
        &mut self,
        request: &ControlRequest,
        terminal: Option<&Entity<TerminalView>>,
        from_shell: bool,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let args = &request.arguments;
        let inside = || ControlResponse::failure("Run this inside an Impulse terminal.");
        let json = args.contains_key("json");
        match request.command.as_str() {
            "notify" => {
                let Some(terminal) = terminal else {
                    answer(inside());
                    return true;
                };
                let message = args.get("message").cloned().unwrap_or_default();
                terminal.update(cx, |t, cx| {
                    t.request_attention(cx);
                    let title = args
                        .get("title")
                        .cloned()
                        .unwrap_or_else(|| t.display_title());
                    t.post_notification(title, message.clone(), false, true, cx);
                });
                let title = args
                    .get("title")
                    .cloned()
                    .unwrap_or_else(|| terminal.read(cx).display_title());
                self.set_notice(
                    if title.is_empty() {
                        message
                    } else {
                        format!("{title}: {message}")
                    },
                    cx,
                );
                answer(ControlResponse::ok());
            }
            "status" => {
                let Some(terminal) = terminal else {
                    answer(inside());
                    return true;
                };
                // Hooks are exact: an MCP status mustn't argue with them.
                if args.get("via").map(String::as_str) == Some("mcp")
                    && terminal.read(cx).agent.reports_by_hook
                {
                    answer(ControlResponse::ok_message(
                        "Impulse's hooks report this agent's state, so set_status changed nothing.",
                    ));
                    return true;
                }
                answer(status(request, terminal, cx));
            }
            "hook" => {
                let agy = args.get("agent").map(String::as_str) == Some("agy");
                // Antigravity reads every answer, and only JSON it knows.
                let nothing = move || {
                    if agy {
                        ControlResponse::ok_message(hook_reply::agy_empty())
                    } else {
                        ControlResponse::ok()
                    }
                };
                // Not ours: ignored quietly.
                let Some(terminal) = terminal else {
                    answer(nothing());
                    return true;
                };
                let mut request = request.clone();
                if agy {
                    agy_subagent(&mut request, terminal, cx);
                }
                let args = &request.arguments;
                let (clash, delivered, subagents_changed) = apply_hook(&request, terminal, cx);
                // Impulse's Stop hook keeps the agent going with another
                // agent's message.
                if let Some(message) = delivered {
                    answer(ControlResponse::ok_message(if agy {
                        hook_reply::agy_continue(&message)
                    } else {
                        hook_reply::block(&message)
                    }));
                    return true;
                }
                let agent = args.get("agent").map(String::as_str);
                let event = args.get("event").map(String::as_str).unwrap_or("");
                let subagent = args.contains_key("subagent");
                if agent == Some("claude") {
                    if subagents_changed
                        || matches!(
                            event,
                            "SubagentStart" | "SubagentStop" | "Stop" | "SessionStart"
                        )
                    {
                        self.follow_subagent_worktrees(terminal, cx);
                    }
                    if event == "SessionStart" {
                        let cwd = terminal.read(cx).cwd.clone();
                        self.check_claude_hooks(cwd, window, cx);
                    }
                }
                if matches!(agent, Some("pi" | "omp")) && event == "SessionStart" {
                    self.check_pi_extension(agent == Some("omp"), window, cx);
                }
                if agy && event == "SessionStart" && !subagent {
                    self.check_agy_hooks(window, cx);
                }
                let tool = args.get("tool").map(String::as_str);
                let reply = if agy && subagent {
                    agy_subagent_reply(event, tool, args.contains_key("agyNewSubagent"))
                } else {
                    hook_events::reply(agent, event, tool).or_else(|| {
                        // Flush any queued mid-turn lifecycle heads-up notes on
                        // PostToolUse for Claude Code, Pi, Oh My Pi, or opencode.
                        (!agy
                            && !subagent
                            && matches!(event, "PostToolUse" | "tool.execute.after")
                            && !terminal.read(cx).agent.pending_hook_notes.is_empty())
                        .then_some(Reply::FlushPendingNotes)
                    })
                };
                let Some(reply) = reply else {
                    answer(nothing());
                    return true;
                };
                // From outside the pane's shell, the hook's folder isn't
                // where git runs: the pane's is.
                if !from_shell {
                    request.arguments.remove("hookCwd");
                }
                self.agent_hook_reply(reply, request, terminal.clone(), clash, answer, cx);
            }
            "turns" => {
                let Some(terminal) = terminal else {
                    answer(inside());
                    return true;
                };
                let limit = args
                    .get("limit")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(TurnList::DEFAULT_LIMIT);
                let list = crate::agent_checkpoints::turn_list(&terminal.read(cx).agent.id, limit);
                answer(ControlResponse::answer(&list, list.text(), json));
            }
            "blocks" => {
                if terminal.is_none() {
                    answer(inside());
                    return true;
                }
                if !from_shell {
                    answer(ControlResponse::failure(
                        "impulse blocks only works from the terminal's own shell, not inside tmux or screen.",
                    ));
                    return true;
                }
                answer(match self.command_blocks(request, terminal, cx) {
                    Ok(Ok(list)) => ControlResponse::answer(&list, list.text(), json),
                    Ok(Err(output)) => ControlResponse::answer(&output, output.text(), json),
                    Err(message) => ControlResponse::failure(message),
                });
            }
            // Review of the last agent turn; other scopes are
            // `control_review`'s.
            "review" if args.get("scope").map(String::as_str) == Some("last-turn") => {
                let turn = self.last_agent_turn(terminal, cx);
                if turn.is_none() && args.contains_key("via") {
                    answer(ControlResponse::failure(
                        "No agent turns recorded yet in this repository.",
                    ));
                    return true;
                }
                self.review_last_agent_turn(terminal.cloned(), window, cx);
                answer(ControlResponse::ok());
            }
            "mcp-tools" => {
                let off = disabled_mcp_tools(SettingsStore::get(cx));
                let mut response = ControlResponse::ok();
                response.data = Some(
                    serde_json::to_vec(&serde_json::json!({ "disabled": off })).unwrap_or_default(),
                );
                answer(response);
            }
            _ => return false,
        }
        true
    }

    /// Claude Code's hooks as an older Impulse installed them miss events
    /// or tools this one listens to, which Agent Integration updates: said
    /// once a run, as a session starts. `cwd`: the session's terminal's
    /// folder, whose project may have them instead.
    fn check_claude_hooks(&mut self, cwd: String, window: &mut Window, cx: &mut Context<Self>) {
        static CHECKED: AtomicBool = AtomicBool::new(false);
        if CHECKED.swap(true, Ordering::Relaxed) {
            return;
        }
        let home = crate::workspace::home();
        let outdated = cx.background_spawn(async move {
            let mut files = vec![home.join(".claude/settings.json")];
            if let Some(root) = impulse_git::branches::repo_root(&cwd) {
                files.push(Path::new(&root).join(".claude/settings.local.json"));
            }
            files.iter().any(|file| {
                hook_installer::claude_hook_status(std::fs::read(file).ok().as_deref())
                    == hook_installer::Status::Outdated
            })
        });
        cx.spawn_in(window, async move |workbench, cx| {
            if !outdated.await {
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let note = Toast::warning(
                    "This version of Impulse listens to more of Claude Code's hooks. Update them to keep its state and subagents exact.",
                )
                .title("Claude Code's hooks are out of date")
                .lifetime(None);
                workbench.note_with_action(note, "Update…", window, cx, |workbench, window, cx| {
                    workbench.present_agent_integration(
                        crate::agent_integration::Part::Hooks,
                        window,
                        cx,
                    )
                });
            });
        })
        .detach();
    }

    /// Impulse's Pi extension as an older Impulse installed it, which Agent
    /// Integration replaces: said once a run, as a Pi session starts, and
    /// once for Oh My Pi's copy (`omp`), in its own folder.
    fn check_pi_extension(&mut self, omp: bool, window: &mut Window, cx: &mut Context<Self>) {
        static CHECKED: AtomicBool = AtomicBool::new(false);
        static CHECKED_OMP: AtomicBool = AtomicBool::new(false);
        if (if omp { &CHECKED_OMP } else { &CHECKED }).swap(true, Ordering::Relaxed) {
            return;
        }
        let agent = if omp {
            crate::agent_integration::Agent::Omp
        } else {
            crate::agent_integration::Agent::Pi
        };
        let home = crate::workspace::home();
        let outdated = cx.background_spawn(async move {
            let environment = hook_installer::agents_environment();
            let home = home.to_string_lossy();
            let folder = if omp {
                hook_installer::omp_agent_directory(&environment, &home)
            } else {
                hook_installer::pi_agent_directory(&environment, &home)
            };
            let file = Path::new(&folder)
                .join("extensions")
                .join(hook_installer::PI_EXTENSION_NAME);
            let text = std::fs::read_to_string(file).ok();
            hook_installer::pi_extension_status(text.as_deref()) == hook_installer::Status::Outdated
        });
        cx.spawn_in(window, async move |workbench, cx| {
            if !outdated.await {
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let note = Toast::warning(if omp {
                    "This version of Impulse's Pi extension tells Oh My Pi and Impulse more. Update it, then start omp again.".to_string()
                } else {
                    "This version of Impulse's Pi extension tells Pi and Impulse more. Update it, then /reload in a running Pi.".to_string()
                })
                .title(if omp {
                    "Impulse's extension for Oh My Pi is out of date"
                } else {
                    "Impulse's Pi extension is out of date"
                })
                .lifetime(None);
                workbench.note_with_action(note, "Update…", window, cx, move |workbench, window, cx| {
                    workbench.present_agent_integration_for(
                        crate::agent_integration::Part::Hooks,
                        Some(agent),
                        window,
                        cx,
                    )
                });
            });
        })
        .detach();
    }

    /// Antigravity's hooks as an older Impulse installed them, which Agent
    /// Integration updates: said once a run, as a session starts.
    fn check_agy_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        static CHECKED: AtomicBool = AtomicBool::new(false);
        if CHECKED.swap(true, Ordering::Relaxed) {
            return;
        }
        let home = crate::workspace::home();
        let outdated = cx.background_spawn(async move {
            let file = home.join(hook_installer::AGY_HOOKS_FILE);
            let data = impulse_kit::safe_fs::read_limited(&file, 16 * 1024 * 1024).ok();
            hook_installer::agy_hook_status(data.as_deref()) == hook_installer::Status::Outdated
        });
        cx.spawn_in(window, async move |workbench, cx| {
            if !outdated.await {
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let note = Toast::warning(
                    "This version of Impulse listens to more of Antigravity's hooks. Update them to keep its state and subagents exact.",
                )
                .title("Antigravity's hooks are out of date")
                .lifetime(None);
                workbench.note_with_action(note, "Update…", window, cx, |workbench, window, cx| {
                    workbench.present_agent_integration_for(
                        crate::agent_integration::Part::Hooks,
                        Some(crate::agent_integration::Agent::Agy),
                        window,
                        cx,
                    )
                });
            });
        })
        .detach();
    }

    /// What Impulse answers a Claude Code hook, or an event from its
    /// opencode plugin or Pi extension, or an Antigravity hook, with
    /// (nothing: an empty ok, or `{}` for Antigravity).
    /// `clash`: the note for an edit made beside a subagent editing the
    /// same file, or for one about to be, why it's stopped.
    fn agent_hook_reply(
        &mut self,
        reply: Reply,
        request: ControlRequest,
        terminal: Entity<TerminalView>,
        clash: Option<String>,
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        let args = request.arguments;
        let settings = SettingsStore::get(cx).clone();
        let cwd = args
            .get("hookCwd")
            .cloned()
            .unwrap_or_else(|| terminal.read(cx).cwd.clone());
        let plugin = hook_events::reads_plugin_replies(args.get("agent").map(String::as_str));
        let agy = args.get("agent").map(String::as_str) == Some("agy");
        // Claude Code takes a note as JSON (a SessionStart hook's plain
        // output is context already); the opencode plugin and the Pi
        // extension, as their own JSON. Antigravity's are kept for its next
        // call to the model (`Pending`).
        let context = move |text: &str| {
            if plugin {
                hook_reply::plugin_context(text)
            } else {
                hook_reply::context(text, "PostToolUse")
            }
        };
        let reply_with = move |text: Option<String>| match text {
            Some(text) => answer(ControlResponse::ok_message(text)),
            None if agy => answer(ControlResponse::ok_message(hook_reply::agy_empty())),
            None => answer(ControlResponse::ok()),
        };
        // An Antigravity note, for the conversation the event came from.
        let pending = Pending {
            terminal: terminal.clone(),
            conversation: args.get("subagent").cloned(),
        };
        match reply {
            Reply::FlushPendingNotes => {
                let notes = pending.take(cx);
                reply_with(notes.map(|n| {
                    if agy {
                        hook_reply::agy_inject_system(&n)
                    } else {
                        context(&n)
                    }
                }));
            }
            Reply::SessionSummary if settings.agent_hook_task_summary => {
                let task = cx.background_spawn(async move { build_listing(&cwd) });
                cx.spawn(async move |_, cx| {
                    let listing = task.await;
                    let text = cx.update(|cx| {
                        let mut listing = listing?;
                        fill_agents(&mut listing, cx);
                        listing.session_summary()
                    });
                    reply_with(text.map(|t| {
                        if plugin {
                            context(&t)
                        } else if agy {
                            hook_reply::agy_inject_system(&t)
                        } else {
                            t
                        }
                    }));
                })
                .detach();
            }
            Reply::BeforeSubagent if settings.agent_hook_subagents => {
                let kind = args.get("toolSubagentType").cloned();
                let isolated = args.contains_key("toolIsolated");
                let note = terminal.update(cx, |t, _| {
                    if agy {
                        t.agent.subagents.agy_launch_note(kind.as_deref(), isolated)
                    } else {
                        t.agent.subagents.launch_note(kind.as_deref(), isolated)
                    }
                });
                // Antigravity's PreToolUse only allows, asks or denies: the
                // note goes with its next call to the model.
                if agy {
                    pending.add(note, cx);
                    return reply_with(None);
                }
                // opencode's plugin adds it to the call's output.
                reply_with(note.map(|n| {
                    if plugin {
                        hook_reply::plugin_context(&n)
                    } else {
                        hook_reply::context(&n, "PreToolUse")
                    }
                }));
            }
            Reply::SubagentStarted if settings.agent_hook_subagents => {
                let note = args
                    .get("subagent")
                    .and_then(|id| terminal.read(cx).agent.subagents.start_note(id));
                // Antigravity's subagent: its first event, a SessionStart
                // or PreInvocation, takes it with the notes it has.
                let note = if agy {
                    match (note, pending.take(cx)) {
                        (Some(note), Some(more)) => Some(format!("{note}\n\n{more}")),
                        (note, more) => note.or(more),
                    }
                } else {
                    note
                };
                reply_with(note.map(|n| {
                    if plugin {
                        hook_reply::plugin_context(&n)
                    } else if agy {
                        hook_reply::agy_inject_system(&n)
                    } else {
                        hook_reply::context(&n, "SubagentStart")
                    }
                }));
            }
            Reply::BeforeEdit => {
                let clash = clash.filter(|_| settings.agent_hook_subagents);
                reply_with(clash.map(|n| {
                    if plugin {
                        hook_reply::plugin_deny(&n)
                    } else if agy {
                        hook_reply::agy_deny(&n)
                    } else {
                        hook_reply::deny(&n)
                    }
                }));
            }
            Reply::EditedFile if !settings.agent_hook_shared_files => {
                let clash = clash.filter(|_| settings.agent_hook_subagents);
                if agy {
                    pending.add(clash, cx);
                    return reply_with(None);
                }
                let extra = pending.take(cx);
                let combined = match (clash, extra) {
                    (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
                    (a, b) => a.or(b),
                };
                reply_with(combined.map(|n| context(&n)))
            }
            Reply::EditedFile => {
                let clash = clash.filter(|_| settings.agent_hook_subagents);
                let Some(file) = args.get("toolFile").cloned() else {
                    if agy {
                        pending.add(clash, cx);
                        return reply_with(None);
                    }
                    let extra = pending.take(cx);
                    let combined = match (clash, extra) {
                        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
                        (a, b) => a.or(b),
                    };
                    return reply_with(combined.map(|n| context(&n)));
                };
                let pane = terminal.read(cx).cwd.clone();
                let task = cx.background_spawn(async move {
                    let dir = Path::new(&file).parent()?.to_string_lossy().into_owned();
                    let root = repo_root(&dir)?;
                    let main = crate::tasks::main_checkout_root(&root);
                    // Only the pane's own repository: a file named anywhere
                    // else mustn't have git run in a repository the user
                    // never opened (its fsmonitor, say).
                    let pane_main = crate::tasks::main_checkout_root(&repo_root(&pane)?);
                    if task_registry::canonical(&pane_main) != task_registry::canonical(&main) {
                        return None;
                    }
                    let changes = crate::tasks::known_changes(&main);
                    let me = task_registry::canonical(&root);
                    let relative = task_registry::canonical(&file)
                        .strip_prefix(&format!("{me}/"))?
                        .to_string();
                    Some((me, relative, changes))
                });
                cx.spawn(async move |_, cx| {
                    let found = task.await;
                    let text = cx.update(|cx| {
                        let (me, relative, changes) = found?;
                        let note = shared_file_note(&relative, &me, &changes, |path| {
                            agents_in_folder(path, cx)
                        })?;
                        // Once per file per terminal.
                        let inserted = terminal.update(cx, |t, _| {
                            let fresh = t.agent.shared_file_notes.insert(relative.clone());
                            if fresh {
                                let agent_name =
                                    t.agent.agent.as_ref().map(|a| a.display_name.clone());
                                crate::agent_messages::emit_folder_event(
                                    AgentEventKind::FileOverlap,
                                    &me,
                                    Some(&t.agent.id),
                                    agent_name.as_deref(),
                                    None,
                                    Some(note.clone()),
                                    vec![relative],
                                );
                            }
                            fresh
                        });
                        inserted.then_some(note)
                    });
                    let extra = (!agy).then(|| cx.update(|cx| pending.take(cx))).flatten();
                    let text = [clash, text, extra]
                        .into_iter()
                        .flatten()
                        .reduce(|a, b| format!("{a}\n\n{b}"));
                    // Kept for Antigravity before it hears back, so its
                    // next call to the model has it.
                    if agy {
                        cx.update(|cx| pending.add(text, cx));
                        return reply_with(None);
                    }
                    reply_with(text.map(|t| context(&t)));
                })
                .detach();
            }
            Reply::RanShell if !settings.agent_hook_dependencies => {
                let extra = (!agy).then(|| pending.take(cx)).flatten();
                reply_with(extra.map(|t| context(&t)))
            }
            Reply::RanShell => {
                let moves = args
                    .get("toolCommand")
                    .is_some_and(|c| impulse_kit::git::command_inspector::moves_head(c));
                if !moves {
                    let extra = (!agy).then(|| pending.take(cx)).flatten();
                    return reply_with(extra.map(|t| context(&t)));
                }
                let task = cx.background_spawn(async move {
                    let (root, changed) = dependency_change(&cwd)?;
                    // Commands go to the agent only from settings the user
                    // trusts.
                    let rules = crate::tasks::already_trusted_project_config(&root)
                        .map(|c| c.on_change)
                        .unwrap_or_default();
                    dependency_note(&changed, &rules)
                });
                cx.spawn(async move |_, cx| {
                    let note = task.await;
                    if agy {
                        cx.update(|cx| pending.add(note, cx));
                        return reply_with(None);
                    }
                    let extra = cx.update(|cx| pending.take(cx));
                    let combined = match (note, extra) {
                        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
                        (a, b) => a.or(b),
                    };
                    reply_with(combined.map(|t| context(&t)))
                })
                .detach();
            }
            Reply::BeforeShell if settings.agent_hook_merge_guard => {
                let Some(command) = args.get("toolCommand").cloned() else {
                    return reply_with(None);
                };
                let refs = impulse_kit::git::command_inspector::merged_refs(&command);
                if refs.is_empty() {
                    return reply_with(None);
                }
                let is_subagent = args.contains_key("subagent");
                let task = cx.background_spawn(async move { merge_candidates(&refs, &cwd) });
                cx.spawn(async move |_, cx| {
                    let candidates = task.await;
                    let response = cx.update(|cx| {
                        let reason = candidates.into_iter().find_map(|c| {
                            let agents: Vec<_> = agents_in_folder(&c.path, cx)
                                .into_iter()
                                .filter(|(_, s)| busy(*s))
                                .collect();
                            merge_question(
                                &c.branch,
                                &c.path,
                                &c.commit,
                                c.uncommitted,
                                c.last_commit,
                                &agents,
                            )
                        })?;
                        Some(if plugin {
                            hook_reply::plugin_ask(&reason)
                        } else if agy {
                            // Asked even if the user always allows it.
                            // Antigravity has no Notification hook, so mark
                            // it waiting locally until the tool or next
                            // model call runs.
                            if !is_subagent {
                                terminal.update(cx, |t, cx| {
                                    t.agent_hook(agy_merge_ask_hook(), Some("agy"), cx);
                                });
                            }
                            hook_reply::agy_ask(&reason)
                        } else {
                            hook_reply::ask(&reason)
                        })
                    });
                    reply_with(response);
                })
                .detach();
            }
            // Only with the setting on, and only where Impulse itself has
            // something to say about the folder.
            Reply::ProjectTrust if settings.agent_hook_project_trust => {
                // Only for the folder Pi asked about: from outside the
                // pane's shell (tmux, say) that folder is dropped, and the
                // pane's own is no answer for it.
                let Some(asked) = args.get("hookCwd").cloned() else {
                    return reply_with(None);
                };
                let trust = self.trust.clone();
                let task = cx.background_spawn(async move { trust.verdict(&asked) });
                cx.spawn(async move |_, _| {
                    reply_with(task.await.map(hook_reply::plugin_trust));
                })
                .detach();
            }
            _ => reply_with(None),
        }
    }

    // MARK: Command blocks

    /// `impulse blocks` (the window's or workspace's terminals and their
    /// latest commands) or `impulse blocks show <id>` (one command's
    /// output): `Ok(Ok)` a list, `Ok(Err)` an output.
    fn command_blocks(
        &self,
        request: &ControlRequest,
        caller: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> Result<Result<BlockList, BlockOutput>, String> {
        let scope = SettingsStore::get(cx).agent_tool_terminal_output.clone();
        if scope == "off" {
            return Err("Reading other terminals is turned off in Impulse's settings (agent_tool_terminal_output).".into());
        }
        let caller_id = caller.map(|c| c.entity_id());
        let terminals: Vec<Entity<TerminalView>> = if scope == "window" {
            self.workspaces
                .iter()
                .flat_map(|w| {
                    w.all_surfaces()
                        .filter_map(Surface::terminal)
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .collect()
        } else {
            let workspace = self.workspaces.iter().find(|w| {
                w.all_surfaces()
                    .filter_map(Surface::terminal)
                    .any(|t| Some(t.entity_id()) == caller_id)
            });
            let Some(workspace) = workspace else {
                return Err("This terminal isn't in a workspace, so there are no terminals beside it to read (agent_tool_terminal_output is workspace).".into());
            };
            workspace
                .all_surfaces()
                .filter_map(Surface::terminal)
                .cloned()
                .collect()
        };
        if let Some(id) = request.arguments.get("show") {
            let block = BlockList::parse(id).and_then(|(terminal, block)| {
                let terminal = terminals
                    .iter()
                    .find(|t| t.read(cx).agent.short_id() == terminal)?;
                terminal.read(cx).backend.command_block(block)
            });
            let Some(block) = block else {
                return Err(format!(
                    "No command block {id} in this workspace's terminals (list them with list_command_blocks)."
                ));
            };
            let lines = request
                .arguments
                .get("lines")
                .and_then(|l| l.parse().ok())
                .unwrap_or(BlockOutput::DEFAULT_LINES);
            return Ok(Err(BlockOutput::new(
                id,
                block.command,
                block.cwd,
                block.exit_code,
                block.ended_at_ms.is_none(),
                &block.output,
                lines,
            )));
        }
        let list = BlockList {
            terminals: terminals
                .iter()
                .map(|terminal| {
                    let view = terminal.read(cx);
                    let short = view.agent.short_id();
                    let summaries = view.backend.command_block_summaries();
                    let skip = summaries
                        .len()
                        .saturating_sub(BlockList::BLOCKS_PER_TERMINAL);
                    let blocks = summaries
                        .into_iter()
                        .skip(skip)
                        .map(|block| Block {
                            id: format!("{short}:{}", block.id.0),
                            command: block.command,
                            folder: block.cwd,
                            exit_code: block.exit_code,
                            started: UNIX_EPOCH + Duration::from_millis(block.started_at_ms),
                            duration_ms: block
                                .ended_at_ms
                                .map(|end| end.saturating_sub(block.started_at_ms)),
                            running: block.ended_at_ms.is_none(),
                        })
                        .collect();
                    Terminal {
                        id: short,
                        title: view.display_title(),
                        folder: (!view.cwd.is_empty()).then(|| view.cwd.clone()),
                        is_caller: Some(terminal.entity_id()) == caller_id,
                        agent: view.agent.agent.as_ref().map(|a| a.display_name.clone()),
                        blocks,
                    }
                })
                .collect(),
        };
        Ok(Ok(list))
    }
}

/// `impulse status`: the agent's state as the program running it reports.
fn status(
    request: &ControlRequest,
    terminal: &Entity<TerminalView>,
    cx: &mut App,
) -> ControlResponse {
    let args = &request.arguments;
    let state = match args.get("state").map(String::as_str) {
        Some("working") => AgentState::Working,
        Some("waiting") => AgentState::NeedsInput,
        Some("done") => AgentState::Done,
        _ => AgentState::Idle,
    };
    // Each report replaces the message (none clears it).
    let message = args.get("message").filter(|m| !m.is_empty()).cloned();
    let command = terminal.update(cx, |t, cx| {
        t.agent.status_message = message;
        t.agent_hook(AgentHook::Status(state), None, cx);
        cx.emit(crate::agent_tracker::AgentSignal::Changed);
        t.running_command().unwrap_or_default()
    });
    // Typed at a prompt, the report ends with this very command.
    let words: Vec<&str> = command.split(' ').filter(|w| !w.is_empty()).collect();
    let alone = args.get("via").map(String::as_str) != Some("mcp")
        && words.len() >= 2
        && (words[0] == "impulse" || words[0].ends_with("/impulse"))
        && words[1] == "status"
        && !command.contains([';', '&', '|']);
    if alone {
        ControlResponse::ok_message(
            "impulse status lasts only while the program that runs it does, so at a prompt it ends right away. Call it from a script or wrapper running in this pane.",
        )
    } else {
        ControlResponse::ok()
    }
}

/// The subagents a Stop says still run in the background (id, type,
/// description): `None` when it doesn't say.
fn background_subagents(args: &BTreeMap<String, String>) -> Option<Vec<(String, String, String)>> {
    let list: Vec<serde_json::Value> = serde_json::from_str(args.get("background")?).ok()?;
    let field = |task: &serde_json::Value, key: &str| {
        task.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    Some(
        list.iter()
            .map(|task| {
                (
                    field(task, "id"),
                    field(task, "agentType"),
                    field(task, "description"),
                )
            })
            .collect(),
    )
}

/// Notes Antigravity gets at its next call to the model, for one of its
/// conversations in the pane: the agent's own (`None`) or a subagent's.
struct Pending {
    terminal: Entity<TerminalView>,
    conversation: Option<String>,
}

impl Pending {
    fn add(&self, note: Option<String>, cx: &mut App) {
        let Some(note) = note else {
            return;
        };
        let conversation = self.conversation.clone();
        self.terminal.update(cx, |t, _| {
            t.agent.pending_hook_notes.push((conversation, note));
        });
    }

    /// The conversation's notes, taken: one text, `None` when there are
    /// none.
    fn take(&self, cx: &mut App) -> Option<String> {
        let notes: Vec<String> = self.terminal.update(cx, |t, _| {
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut t.agent.pending_hook_notes)
                .into_iter()
                .partition(|(conversation, _)| *conversation == self.conversation);
            t.agent.pending_hook_notes = rest;
            mine.into_iter().map(|(_, note)| note).collect()
        });
        (!notes.is_empty()).then(|| notes.join("\n\n"))
    }
}

/// Antigravity's subagents are conversations of their own, whose hooks run
/// in the same terminal as its agent's: one that isn't the agent's, known
/// or coming while the agent is launching or running a subagent, is a
/// subagent's (`subagent` set to it, `agyNewSubagent` the first time, with
/// the type its call asked for). Any other is a new session of the agent's.
fn agy_subagent(request: &mut ControlRequest, terminal: &Entity<TerminalView>, cx: &App) {
    let Some(conversation) = request.arguments.get("session").cloned() else {
        return;
    };
    let tracker = &terminal.read(cx).agent;
    let Some((_, parent)) = tracker.session.as_ref().filter(|(agent, _)| agent == "agy") else {
        return;
    };
    if *parent == conversation {
        return;
    }
    let known = tracker.agy_subagents.contains(&conversation);
    let launching = tracker.state() == Some(AgentState::Working)
        && (tracker.subagents.is_launching() || tracker.subagents.running_count() > 0);
    if !known && !launching {
        return;
    }
    if !known {
        request
            .arguments
            .insert("agyNewSubagent".into(), "1".into());
        let kind = tracker.subagents.launching_type().unwrap_or_default();
        request
            .arguments
            .insert("subagentType".into(), kind.to_string());
    }
    request.arguments.insert("subagent".into(), conversation);
}

/// Drop queued notes for a finished Antigravity subagent conversation.
fn drop_pending_notes(notes: &mut Vec<(Option<String>, String)>, conversation: &str) {
    notes.retain(|(owner, _)| owner.as_deref() != Some(conversation));
}

/// The local `NeedsInput` hook event emitted when Impulse answers an
/// Antigravity `run_command` PreToolUse with `force_ask`.
fn agy_merge_ask_hook() -> AgentHook {
    AgentHook::Notification("Antigravity needs your permission to use run_command".into())
}

/// Whether this is Antigravity's Stop with work it started still going on
/// (`fullyIdle: false`, which proto3 JSON omits as its default value:
/// subagents running in the background).
fn agy_waits_for_subagents(
    agent: Option<&str>,
    event: &str,
    args: &BTreeMap<String, String>,
) -> bool {
    agent == Some("agy")
        && event == "Stop"
        && args.get("fullyIdle").map(String::as_str) != Some("1")
}

/// What an Antigravity subagent's event may be answered with: its notes as
/// it starts (the first event that can take them) and at each call to the
/// model, and what its tools get as the agent's do. Never the session's
/// summary, nor a turn's end.
fn agy_subagent_reply(event: &str, tool: Option<&str>, new: bool) -> Option<Reply> {
    match hook_events::reply(Some("agy"), event, tool)? {
        Reply::SessionSummary | Reply::FlushPendingNotes if new => Some(Reply::SubagentStarted),
        Reply::SessionSummary | Reply::BeforeSubagent => None,
        reply => Some(reply),
    }
}

/// The Claude Code hook event an Antigravity event stands for, as far as
/// subagents go: its turn starts at its first call to the model, and a
/// subagent's conversation ends at its Stop (it starts at its first event,
/// which the caller knows).
fn agy_subagent_event(event: &str, invocation: Option<u64>, subagent: bool) -> Option<&str> {
    if subagent {
        return match event {
            "Stop" => Some("SubagentStop"),
            "PreToolUse" | "PostToolUse" => Some(event),
            _ => None,
        };
    }
    Some(if hook_events::agy_starts_turn(event, invocation) {
        "UserPromptSubmit"
    } else {
        event
    })
}

/// What a hook says about the agent's state and its subagents. Returns the
/// note for an edit made at the same time as another agent's edit of the
/// same file in the checkout, or, before such an edit, why it's stopped.
/// Returns the note for a clashing edit, the messages a Stop hook's
/// answer delivers (`agent_messages::hook_event`), and whether visible
/// subagent state changed.
fn apply_hook(
    request: &ControlRequest,
    terminal: &Entity<TerminalView>,
    cx: &mut App,
) -> (Option<String>, Option<String>, bool) {
    let args = &request.arguments;
    let agent = args.get("agent").cloned();
    let event = args.get("event").map(String::as_str).unwrap_or("");
    let tool = args.get("tool").map(String::as_str);
    let mut background = background_subagents(args);
    let invocation = args.get("invocation").and_then(|n| n.parse().ok());
    let hook = hook_events::hook_with(
        agent.as_deref(),
        event,
        tool,
        args.get("message").map(String::as_str),
        hook_events::Details {
            invocation,
            termination: args
                .get("termination")
                .or_else(|| args.get("reason"))
                .map(String::as_str),
        },
    );
    let session = args.get("session").filter(|s| !s.is_empty()).cloned();
    let agy_waits = agy_waits_for_subagents(agent.as_deref(), event, args);
    if agent.as_deref() == Some("agy") {
        let subagent = args.get("subagent").cloned();
        let new = args.contains_key("agyNewSubagent");
        if let Some(id) = &subagent {
            // A subagent's conversation: its own events, which neither
            // change the agent's state or session nor end its turn.
            let (clash, subagents_changed) = terminal.update(cx, |t, cx| {
                let rev_before = t.agent.subagents.revision();
                let counts_before = (
                    t.agent.subagents.running_count(),
                    t.agent.subagents.all().len(),
                );
                if new {
                    t.agent.agy_subagents.insert(id.clone());
                    follow_subagents(
                        args,
                        agent.as_deref(),
                        "SubagentStart",
                        tool,
                        None,
                        &t.cwd,
                        &mut t.agent.subagents,
                    );
                    let agent_name = t.agent.agent.as_ref().map(|a| a.display_name.clone());
                    crate::agent_messages::emit_folder_event(
                        AgentEventKind::SubagentStarted,
                        &t.cwd,
                        Some(&t.agent.id),
                        agent_name.as_deref(),
                        None,
                        args.get("subagentDescription")
                            .or_else(|| args.get("subagentType"))
                            .cloned(),
                        Vec::new(),
                    );
                }
                let clash = agy_subagent_event(event, invocation, true).and_then(|sub_ev| {
                    let res = follow_subagents(
                        args,
                        agent.as_deref(),
                        sub_ev,
                        tool,
                        None,
                        &t.cwd,
                        &mut t.agent.subagents,
                    );
                    if sub_ev == "SubagentStop" {
                        let agent_name = t.agent.agent.as_ref().map(|a| a.display_name.clone());
                        crate::agent_messages::emit_folder_event(
                            AgentEventKind::SubagentStopped,
                            &t.cwd,
                            Some(&t.agent.id),
                            agent_name.as_deref(),
                            None,
                            args.get("message")
                                .map(|m| truncate_cleanly(&crate::agent_messages::cleaned(m), 300)),
                            Vec::new(),
                        );
                    }
                    res
                });
                if event == "Stop" {
                    drop_pending_notes(&mut t.agent.pending_hook_notes, id);
                }
                // Keep the parent's silence_with_hooks timer alive while
                // subagents are actively firing hooks.
                t.agent.machine.touch_hook(std::time::Instant::now());
                t.schedule_agent_tick(cx);
                // One finishing after the agent's turn ended: its report is
                // waited for.
                t.schedule_report_wait(cx);
                let subagents_changed = t.agent.subagents.revision() != rev_before;
                let counts_changed = (
                    t.agent.subagents.running_count(),
                    t.agent.subagents.all().len(),
                ) != counts_before;
                if subagents_changed {
                    crate::agent_messages::bump_subagent_activity();
                    // Only notify the workbench chrome when a subagent starts
                    // or finishes; tool changes stay local to the terminal and
                    // AgentActivityView.
                    if counts_changed {
                        cx.emit(crate::agent_tracker::AgentSignal::Changed);
                    }
                    cx.notify();
                }
                (clash, subagents_changed)
            });
            return (clash, None, subagents_changed);
        }
        // A Stop that's fully idle ends every subagent; one that isn't
        // leaves them running in the background.
        if event == "Stop" && !agy_waits {
            background = Some(Vec::new());
        }
    }
    let subagent_event = match agent.as_deref() {
        Some("agy") => agy_subagent_event(event, invocation, false),
        _ => Some(event),
    };
    terminal.update(cx, |t, cx| {
        let rev_before = t.agent.subagents.revision();
        let reports_before = t.agent.reports_by_hook;
        let session_before = t.agent.session.clone();
        let state_before = t.agent.state();
        let mut still_running = background.as_ref().is_some_and(|b| !b.is_empty());
        let clash = matches!(
            agent.as_deref(),
            Some("claude" | "opencode" | "omp" | "agy")
        )
        .then_some(subagent_event)
        .flatten()
        .and_then(|event| {
            follow_subagents(
                args,
                agent.as_deref(),
                event,
                tool,
                background,
                &t.cwd,
                &mut t.agent.subagents,
            )
        });
        let subagents_changed = t.agent.subagents.revision() != rev_before;
        if subagents_changed {
            crate::agent_messages::bump_subagent_activity();
        }
        if let Some(sub_ev) = subagent_event {
            let mapped = hook_events::subagent_event(agent.as_deref(), sub_ev);
            if mapped == "SubagentStart" {
                let agent_name = t.agent.agent.as_ref().map(|a| a.display_name.clone());
                crate::agent_messages::emit_folder_event(
                    AgentEventKind::SubagentStarted,
                    &t.cwd,
                    Some(&t.agent.id),
                    agent_name.as_deref(),
                    None,
                    args.get("subagentDescription")
                        .or_else(|| args.get("subagentType"))
                        .cloned(),
                    Vec::new(),
                );
            } else if mapped == "SubagentStop" {
                let agent_name = t.agent.agent.as_ref().map(|a| a.display_name.clone());
                crate::agent_messages::emit_folder_event(
                    AgentEventKind::SubagentStopped,
                    &t.cwd,
                    Some(&t.agent.id),
                    agent_name.as_deref(),
                    None,
                    args.get("message")
                        .map(|m| truncate_cleanly(&crate::agent_messages::cleaned(m), 300)),
                    Vec::new(),
                );
            }
        }
        if !args.contains_key("subagent") {
            if let Some(tool_name) = tool.filter(|t| !t.trim().is_empty()) {
                t.agent.last_tool = Some(tool_name.to_string());
            }
            if matches!(
                event,
                "PermissionRequest" | "permission.asked" | "prompt.start" | "Notification"
            ) {
                let preserve_existing = event == "Notification"
                    && t.agent.state() == Some(AgentState::NeedsInput)
                    && t.agent.last_permission_detail.is_some();
                if !preserve_existing {
                    let detail = args
                        .get("toolCommand")
                        .or_else(|| args.get("toolFile"))
                        .or_else(|| args.get("toolDescription"))
                        .or_else(|| args.get("toolInput"))
                        .or_else(|| args.get("message"))
                        .map(|d| truncate_cleanly(&crate::agent_messages::cleaned(d), 400))
                        .filter(|d| !d.is_empty());
                    if detail.is_some() {
                        t.agent.last_permission_detail = detail;
                    }
                }
            }
        }
        if agent.as_deref() == Some("agy") && event == "SessionStart" {
            // A new session: its subagents and notes aren't this one's.
            t.agent.agy_subagents.clear();
            t.agent.pending_hook_notes.clear();
        }
        if agy_waits {
            let subagents = &t.agent.subagents;
            still_running = subagents.running_count() > 0 || subagents.is_launching();
        }
        // Subagents still running, or finished but not yet reported to the
        // agent, each bring it back for another turn.
        let now = std::time::Instant::now();
        let mut hook = hook.map(|hook| match hook {
            AgentHook::Stopped if still_running || t.agent.subagents.awaiting_reports(now) > 0 => {
                AgentHook::AwaitingSubagents
            }
            hook => hook,
        });
        let raw_hook_before_continue = hook.clone();
        let pane = t.agent.id.clone();
        crate::agent_messages::remember(&pane, &cx.entity());
        crate::agent_messages::drop_revoked(&pane, cx);
        let crate::agent_messages::HookMailboxOutcome {
            delivered,
            next_origin,
            async_replies,
            answered_senders,
            ignored_duplicate,
        } = crate::agent_messages::hook_event_full(
            &pane,
            agent.as_deref(),
            event,
            hook.as_ref(),
            args.get("message").map(String::as_str),
        );
        if ignored_duplicate {
            return (clash, None, subagents_changed);
        }
        if !async_replies.is_empty() {
            cx.defer(move |cx| {
                crate::agent_messages::deliver_async_reply_notices(async_replies, cx);
            });
        }
        // Record turn telemetry, persistence, event log, and follower lifecycle
        // triggers whenever a hook reports a real turn end.
        if let Some(ended_hook) = &raw_hook_before_continue {
            if matches!(ended_hook, AgentHook::AwaitingSubagents) {
                let pending_msg = args
                    .get("message")
                    .map(|m| crate::agent_messages::cleaned(m))
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty());
                t.agent.awaiting_subagents_message = pending_msg.clone();
                if let Some(msg) = pending_msg {
                    t.agent.last_turn_message = Some(msg);
                }
            }
            let turn_end = match ended_hook {
                AgentHook::Stopped
                    if matches!(event, "Interrupted" | "session.execution.interrupted") =>
                {
                    Some(TurnEnd::Interrupted)
                }
                AgentHook::Stopped => Some(TurnEnd::Finished),
                AgentHook::Interrupted => Some(TurnEnd::Interrupted),
                AgentHook::Failed(err) => {
                    let clean_err = crate::agent_messages::cleaned(err);
                    Some(TurnEnd::Failed(clean_err.trim().to_string()))
                }
                _ => None,
            };
            if let Some(ended) = turn_end {
                t.agent.reports_by_hook = true;
                t.agent.completed_turns += 1;
                t.agent.last_turn_exited = false;
                t.agent.awaiting_subagents_message = None;
                t.agent
                    .pending_hook_notes
                    .retain(|(conv, note)| conv.is_some() || !note.starts_with("Impulse ["));
                let this_turn_message = args
                    .get("message")
                    .map(|m| crate::agent_messages::cleaned(m))
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .or_else(|| match &ended {
                        TurnEnd::Failed(err) if !err.is_empty() => Some(err.clone()),
                        _ => None,
                    });
                // Preserve UI "Previous message" on empty turn ends while only
                // persisting/emitting `this_turn_message` for the turn that just ended.
                if let Some(msg) = &this_turn_message {
                    t.agent.last_turn_message = Some(msg.clone());
                }
                t.agent.last_turn_end = Some(ended.clone());
                let agent_display = t
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    .or_else(|| {
                        agent
                            .as_deref()
                            .and_then(impulse_kit::agents::known_agents::built_in_kind)
                            .map(|k| k.display_name.clone())
                    })
                    .unwrap_or_else(|| "Agent".into());
                crate::agent_messages::persist_last_turn_for_folder(
                    &t.cwd,
                    SavedLastTurn {
                        last_message: this_turn_message.clone(),
                        turn_ended: t.agent.turn_ended_label().map(String::from),
                        last_tool: t.agent.last_tool.clone(),
                        agent: Some(agent_display.clone()),
                    },
                );
                match &ended {
                    TurnEnd::Finished => {
                        crate::agent_messages::emit_folder_event(
                            AgentEventKind::TurnFinished,
                            &t.cwd,
                            Some(&pane),
                            Some(&agent_display),
                            t.agent.last_tool.as_deref(),
                            this_turn_message
                                .as_deref()
                                .map(|m| truncate_cleanly(m, 400)),
                            Vec::new(),
                        );
                    }
                    TurnEnd::Failed(err) => {
                        crate::agent_messages::emit_folder_event(
                            AgentEventKind::TurnFailed,
                            &t.cwd,
                            Some(&pane),
                            Some(&agent_display),
                            t.agent.last_tool.as_deref(),
                            (!err.is_empty()).then(|| truncate_cleanly(err, 400)),
                            Vec::new(),
                        );
                    }
                    TurnEnd::Interrupted => {}
                }
                let finished_origin = t.agent.turn_origin.clone();
                let last_msg = this_turn_message;
                let last_tool = t.agent.last_tool.clone();
                let messaged = t.agent.messaged_folders_this_turn.clone();
                let called_finish = t.agent.called_finish_this_turn;
                let folder = t.cwd.clone();
                let pane_for_note = pane.clone();
                let name_for_note = agent_display.clone();
                let answered_for_note = answered_senders.clone();
                cx.defer(move |cx| {
                    crate::agent_messages::on_turn_completed(
                        pane_for_note,
                        folder,
                        name_for_note,
                        finished_origin,
                        ended,
                        last_msg,
                        last_tool,
                        messaged,
                        called_finish,
                        answered_for_note,
                        cx,
                    );
                });
            }
        }
        if delivered.is_some() {
            // It carries on with the message(s) delivered by the Stop hook.
            let origin = next_origin.unwrap_or(crate::agent_tracker::TurnOrigin::SystemNote);
            t.agent
                .pending_hook_notes
                .retain(|(conv, _)| conv.is_some());
            match t.agent.machine.state() {
                AgentState::NeedsInput => {
                    // Transition NeedsInput -> Working first so InputResolved
                    // and input cleanup happen before the continuation TurnStarted.
                    t.agent_hook(AgentHook::PromptSubmitted, agent.as_deref(), cx);
                    let agent_display = t
                        .agent
                        .agent
                        .as_ref()
                        .map(|a| a.display_name.clone())
                        .unwrap_or_else(|| "Agent".into());
                    crate::agent_checkpoints::turn_ended(&pane);
                    crate::agent_checkpoints::turn_started(&pane, &agent_display, &t.cwd);
                    t.agent.turn_origin = origin;
                    t.agent.messaged_folders_this_turn.clear();
                    t.agent.called_finish_this_turn = false;
                    t.agent.last_turn_exited = false;
                    t.agent.awaiting_subagents_message = None;
                    crate::agent_messages::emit_folder_event(
                        AgentEventKind::TurnStarted,
                        &t.cwd,
                        Some(&pane),
                        Some(&agent_display),
                        None,
                        None,
                        Vec::new(),
                    );
                    hook = None;
                }
                AgentState::Working => {
                    let agent_display = t
                        .agent
                        .agent
                        .as_ref()
                        .map(|a| a.display_name.clone())
                        .unwrap_or_else(|| "Agent".into());
                    crate::agent_checkpoints::turn_ended(&pane);
                    crate::agent_checkpoints::turn_started(&pane, &agent_display, &t.cwd);
                    t.agent.turn_origin = origin;
                    t.agent.messaged_folders_this_turn.clear();
                    t.agent.called_finish_this_turn = false;
                    t.agent.last_turn_exited = false;
                    t.agent.awaiting_subagents_message = None;
                    crate::agent_messages::emit_folder_event(
                        AgentEventKind::TurnStarted,
                        &t.cwd,
                        Some(&pane),
                        Some(&agent_display),
                        None,
                        None,
                        Vec::new(),
                    );
                    hook = Some(AgentHook::PromptSubmitted);
                }
                _ => {
                    t.agent.next_turn_origin = Some(origin);
                    hook = Some(AgentHook::PromptSubmitted);
                }
            }
        }
        if matches!(hook, Some(AgentHook::SessionEnded)) {
            if t.agent.agent.is_some() {
                t.agent.reports_by_hook = true;
                t.end_agent(cx);
            }
            return (clash, None, subagents_changed);
        }
        if let Some(hook) = hook {
            t.agent_hook(hook, agent.as_deref(), cx);
        } else if t.agent.machine.state() == AgentState::Working
            && (args.contains_key("subagent")
                || matches!(
                    subagent_event.map(|e| hook_events::subagent_event(agent.as_deref(), e)),
                    Some("SubagentStart" | "SubagentStop")
                ))
        {
            t.agent.machine.touch_hook(now);
            t.schedule_agent_tick(cx);
        }
        t.schedule_report_wait(cx);
        t.agent.reports_by_hook = true;
        if let (Some(agent), Some(session)) = (agent, session) {
            // Another session in the same terminal: what the user allowed
            // the last one's messages isn't for this one.
            if t.agent
                .session
                .as_ref()
                .is_some_and(|known| *known != (agent.clone(), session.clone()))
            {
                crate::agent_messages::sender_changed(&t.agent.id);
            }
            t.agent.session = Some((agent, session));
        }
        if subagents_changed
            || t.agent.reports_by_hook != reports_before
            || t.agent.session != session_before
            || t.agent.state() != state_before
        {
            cx.notify();
        }
        (clash, delivered, subagents_changed)
    })
}

/// Claude Code's subagents, from one of its hook events, or opencode's,
/// from its plugin's events (named as Claude Code's,
/// `hook_events::subagent_event`); the note for a clashing edit, or before
/// one, why it's stopped. `pane`: the terminal's folder, which files are
/// named relative to when the hook doesn't say its own.
fn follow_subagents(
    args: &BTreeMap<String, String>,
    agent: Option<&str>,
    event: &str,
    tool: Option<&str>,
    background: Option<Vec<(String, String, String)>>,
    pane: &str,
    subagents: &mut impulse_kit::agents::subagents::Subagents,
) -> Option<String> {
    let now = std::time::Instant::now();
    let arg = |key: &str| args.get(key).map(String::as_str);
    let subagent = arg("subagent");
    let calls_agent = hook_events::starts_subagent(agent, tool);
    let event = hook_events::subagent_event(agent, event);
    match event {
        "SessionStart" => subagents.clear(),
        "UserPromptSubmit" => {
            subagents.new_turn();
            if agent == Some("agy") {
                subagents.all_reported();
            }
        }
        "Stop" if agy_waits_for_subagents(agent, "Stop", args) => {
            subagents.turn_ended_in_background(now)
        }
        "Stop" => {
            if let Some(running) = background {
                subagents.still_running(&running, now);
            }
            subagents.turn_ended(now);
            if agent == Some("agy") {
                subagents.all_reported();
            }
        }
        "PreToolUse" if calls_agent => subagents.launching(
            arg("toolDescription"),
            arg("toolSubagentType"),
            args.contains_key("toolIsolated"),
        ),
        "PostToolUse" if calls_agent => {
            if args.contains_key("toolError") {
                subagents.launch_failed(arg("toolDescription"), arg("toolSubagentType"));
            } else if let Some(id) = arg("launched") {
                subagents.launched(
                    id,
                    arg("toolDescription"),
                    args.contains_key("launchedAsync"),
                    now,
                );
            }
        }
        "SubagentStart" => {
            if let Some(id) = subagent {
                subagents.started(id, arg("subagentType").unwrap_or(""), arg("hookCwd"), now);
                if let Some(description) = arg("subagentDescription") {
                    subagents.launched(id, Some(description), false, now);
                }
            }
        }
        "SubagentStop" => {
            if let Some(id) = subagent {
                subagents.stopped(id, arg("message"), now);
            }
        }
        _ => {}
    }
    // Claude Code's turn that tells the agent, or opencode's plugin seeing
    // the result reach it.
    if let Some(ids) = arg("notified") {
        subagents.reported(&ids.split(',').collect::<Vec<_>>());
    }
    if let (Some(id), Some(tool), "PreToolUse" | "PostToolUse") = (subagent, tool, event) {
        subagents.used_tool(id, tool);
    }
    if let (Some(id), Some(cwd)) = (subagent, arg("hookCwd")) {
        subagents.worked_in(id, cwd, pane);
    }
    if !hook_events::edits_files(agent, tool) {
        return None;
    }
    let file = arg("toolFile")?;
    let folder = arg("hookCwd").unwrap_or(pane);
    let relative = file
        .strip_prefix(&format!("{}/", folder.trim_end_matches('/')))
        .unwrap_or(file);
    match event {
        "PreToolUse" => Some(subagents.before_edit(subagent, file)?.warning(relative)),
        "PostToolUse" => Some(subagents.edited(subagent, file, now)?.note(relative)),
        _ => None,
    }
}

/// A task branch a command would merge.
pub(crate) struct MergeCandidate {
    pub branch: String,
    pub path: String,
    pub commit: String,
    pub uncommitted: usize,
    pub last_commit: Option<SystemTime>,
}

/// The tasks (other than the caller's) whose branches `refs` name, with
/// what they have in progress. Off the main thread.
pub(crate) fn merge_candidates(refs: &[String], cwd: &str) -> Vec<MergeCandidate> {
    let Some(root) = repo_root(cwd) else {
        return Vec::new();
    };
    let Some(registry) = crate::tasks::registry(&root) else {
        return Vec::new();
    };
    let remotes = impulse_git::operations::remotes(&root);
    let me = task_registry::canonical(&root);
    let merged: Vec<(String, TaskRecord, String)> = refs
        .iter()
        .filter_map(|reference| {
            let branch = remotes
                .iter()
                .find_map(|remote| reference.strip_prefix(&format!("{remote}/")))
                .unwrap_or(reference);
            let record = registry.record_for_branch(branch)?;
            if task_registry::canonical(&record.path) == me {
                return None;
            }
            let commit =
                impulse_git::scoped_diff::resolve_commit(&root, &format!("refs/heads/{branch}"))?;
            Some((branch.to_string(), record.clone(), commit))
        })
        .collect();
    // As they are now, not as an open workspace last read them: an agent's
    // last edits are what the question is about.
    let checkouts: Vec<String> = merged
        .iter()
        .map(|(_, record, _)| task_registry::canonical(&record.path))
        .collect();
    let snapshots = crate::tasks::read_snapshots(&checkouts);
    merged
        .into_iter()
        .map(|(branch, record, commit)| MergeCandidate {
            branch,
            uncommitted: snapshots
                .get(&task_registry::canonical(&record.path))
                .map_or(0, |s| s.changed_file_count()),
            path: record.path,
            last_commit: impulse_git::operations::commit_date(&commit, &root),
            commit,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A merge is asked about by what the task's folder holds, whatever the
    /// snapshot its open workspace last read says.
    #[test]
    fn merge_candidates_count_files_changed_a_moment_ago() {
        use crate::tasks::git;
        let base = std::env::temp_dir().join(format!("impulse-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("app")).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        let app = base.join("app");
        git(&app, &["init", "-q"]);
        git(&app, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let folder = "../app.worktrees/busy";
        git(&app, &["worktree", "add", "-q", "-b", "busy", folder]);
        let task = base.join("app.worktrees/busy");
        let path = task.to_string_lossy().into_owned();
        let clean = impulse_git::snapshot::snapshot(&path, false).unwrap();
        crate::repository_state::hold_in_test(&path, clean);
        std::fs::write(task.join("new.txt"), "x").unwrap();
        let found = merge_candidates(&["busy".into()], &app.to_string_lossy());
        let counts: Vec<_> = found.iter().map(|c| (&*c.branch, c.uncommitted)).collect();
        assert_eq!(counts, [("busy", 1)]);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn changes(path: &str, files: &[&str]) -> Changes {
        Changes::new(
            path,
            name_of(path),
            files.iter().map(|f| f.to_string()).collect(),
        )
    }

    #[test]
    fn shared_files_name_the_other_workspace_and_its_agent() {
        let list = vec![
            changes("/r/app", &["src/page.tsx"]),
            changes("/r/app.worktrees/upgrade", &["src/page.tsx", "x"]),
            changes("/r/app.worktrees/mine", &["src/page.tsx"]),
        ];
        let note = shared_file_note("src/page.tsx", "/r/app.worktrees/mine", &list, |path| {
            if path.ends_with("upgrade") {
                vec![("Claude Code".into(), AgentState::Working)]
            } else {
                Vec::new()
            }
        })
        .unwrap();
        assert_eq!(
            note,
            "Impulse: src/page.tsx is also changed in the main checkout (app) and the task upgrade, where Claude Code is working. Two workspaces changing the same file will conflict when merged: keep your changes there focused, or check with the user."
        );
        assert_eq!(
            shared_file_note("x", "/r/app.worktrees/upgrade", &list, |_| Vec::new()),
            None
        );
    }

    #[test]
    fn dependency_notes_name_the_files_and_commands() {
        let changed = vec!["package-lock.json".to_string(), "src/a.ts".to_string()];
        assert_eq!(
            dependency_note(&changed, &Default::default()).as_deref(),
            Some("Impulse: that changed package-lock.json. Reinstall dependencies (or rebuild images) before running tests.")
        );
        let rules = [("package-lock.json".to_string(), "npm ci".to_string())]
            .into_iter()
            .collect();
        assert_eq!(
            dependency_note(&changed, &rules).as_deref(),
            Some("Impulse: that changed package-lock.json. Bring the dependencies up to date before running tests: npm ci")
        );
        assert_eq!(
            dependency_note(&["src/a.ts".into()], &Default::default()),
            None
        );
    }

    #[test]
    fn merge_questions_say_why() {
        assert_eq!(
            merge_question("fix", "/r/app.worktrees/fix", "0123456789", 0, None, &[]),
            None
        );
        assert_eq!(
            merge_question(
                "fix",
                "/r/app.worktrees/fix",
                "0123456789",
                2,
                None,
                &[("Codex".into(), AgentState::NeedsInput)]
            )
            .as_deref(),
            Some("fix is still being worked on: Codex is waiting for input in the fix task. Merge 0123456 anyway? Anything committed to fix after it won't be included.")
        );
        assert_eq!(
            merge_question("fix", "/r/app.worktrees/fix", "abcdef0", 1, None, &[]).as_deref(),
            Some("fix is still being worked on: The fix task has 1 uncommitted file. Merge abcdef0 anyway? Anything committed to fix after it won't be included.")
        );
    }

    #[test]
    fn antigravity_subagents_answer_as_subagents() {
        // Its first event that takes text gets the start note.
        assert_eq!(
            agy_subagent_reply("SessionStart", None, true),
            Some(Reply::SubagentStarted)
        );
        assert_eq!(
            agy_subagent_reply("PreInvocation", None, true),
            Some(Reply::SubagentStarted)
        );
        // Later: its notes, and its tools' answers, but no summary of the
        // repository's workspaces and no launch notes of its own.
        assert_eq!(agy_subagent_reply("SessionStart", None, false), None);
        assert_eq!(
            agy_subagent_reply("PreInvocation", None, false),
            Some(Reply::FlushPendingNotes)
        );
        assert_eq!(
            agy_subagent_reply("PreToolUse", Some("edit_file"), false),
            Some(Reply::BeforeEdit)
        );
        assert_eq!(
            agy_subagent_reply("PostToolUse", Some("write_to_file"), false),
            Some(Reply::EditedFile)
        );
        assert_eq!(
            agy_subagent_reply("PreToolUse", Some("invoke_subagent"), false),
            None
        );
        assert_eq!(agy_subagent_reply("Stop", None, false), None);
    }

    #[test]
    fn antigravity_events_stand_for_claude_codes_for_subagents() {
        let agent = |event, invocation| agy_subagent_event(event, invocation, false);
        assert_eq!(agent("PreInvocation", Some(0)), Some("UserPromptSubmit"));
        assert_eq!(agent("PreInvocation", Some(4)), Some("PreInvocation"));
        assert_eq!(agent("SessionStart", None), Some("SessionStart"));
        assert_eq!(agent("Stop", None), Some("Stop"));
        assert_eq!(agent("PreToolUse", None), Some("PreToolUse"));
        // A subagent's conversation never starts the agent's turn or ends
        // it, nor clears its subagents.
        let subagent = |event, invocation| agy_subagent_event(event, invocation, true);
        assert_eq!(subagent("Stop", None), Some("SubagentStop"));
        assert_eq!(subagent("PreInvocation", Some(0)), None);
        assert_eq!(subagent("SessionStart", None), None);
        assert_eq!(subagent("PostToolUse", None), Some("PostToolUse"));
    }

    #[test]
    fn antigravity_subagents_are_followed_and_their_edits_clash() {
        use impulse_kit::agents::subagents::Subagents;
        let args = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let mut subagents = Subagents::default();
        let follow = |subagents: &mut Subagents, pairs: &[(&str, &str)], event, tool| {
            follow_subagents(
                &args(pairs),
                Some("agy"),
                event,
                tool,
                None,
                "/repo",
                subagents,
            )
        };
        // The agent's call, then the subagent's conversation starting.
        follow(
            &mut subagents,
            &[
                ("toolDescription", "write the parser"),
                ("toolSubagentType", "coder"),
            ],
            "PreToolUse",
            Some("invoke_subagent"),
        );
        assert!(subagents.is_launching());
        assert_eq!(subagents.launching_type(), Some("coder"));
        follow(
            &mut subagents,
            &[("subagent", "c1"), ("subagentType", "coder")],
            "SubagentStart",
            None,
        );
        assert_eq!(subagents.running_count(), 1);
        assert_eq!(subagents.all()[0].label(), "write the parser");
        // The subagent edits a file, then the agent does: a clash, noted.
        assert_eq!(
            follow(
                &mut subagents,
                &[("subagent", "c1"), ("toolFile", "/repo/a.rs")],
                "PostToolUse",
                Some("edit_file"),
            ),
            None
        );
        let warning = follow(
            &mut subagents,
            &[("toolFile", "/repo/a.rs")],
            "PreToolUse",
            Some("edit_file"),
        )
        .unwrap();
        assert!(warning.contains("stopped this edit of a.rs"));
        follow(
            &mut subagents,
            &[("subagent", "c1"), ("message", "Parser written.")],
            "SubagentStop",
            None,
        );
        assert_eq!(subagents.running_count(), 0);
        assert_eq!(
            subagents.all()[0].result.as_deref(),
            Some("Parser written.")
        );
    }

    #[test]
    fn antigravitys_subagents_outlive_a_stop_that_isnt_fully_idle() {
        use impulse_kit::agents::subagents::Subagents;
        let args = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let mut subagents = Subagents::default();
        let follow = |subagents: &mut Subagents,
                      pairs: &[(&str, &str)],
                      event,
                      tool,
                      background: Option<Vec<(String, String, String)>>| {
            follow_subagents(
                &args(pairs),
                Some("agy"),
                event,
                tool,
                background,
                "/repo",
                subagents,
            )
        };
        assert!(!agy_waits_for_subagents(
            Some("agy"),
            "Stop",
            &args(&[("fullyIdle", "1")])
        ));
        // Proto3 JSON omits fullyIdle when false.
        assert!(agy_waits_for_subagents(Some("agy"), "Stop", &args(&[])));
        assert!(!agy_waits_for_subagents(
            Some("claude"),
            "Stop",
            &args(&[("fullyIdle", "0")])
        ));
        assert!(!agy_waits_for_subagents(
            Some("agy"),
            "PreInvocation",
            &args(&[])
        ));
        let explicit_false = [("fullyIdle", "0")];
        assert!(agy_waits_for_subagents(
            Some("agy"),
            "Stop",
            &args(&explicit_false)
        ));
        // Exercise both omitted (proto3 default) and explicit false on Stop.
        for stop_args in [&[][..], &explicit_false[..]] {
            subagents.clear();
            follow(&mut subagents, &[], "UserPromptSubmit", None, None);
            follow(
                &mut subagents,
                &[
                    ("toolDescription", "write the parser"),
                    ("toolSubagentType", "coder"),
                ],
                "PreToolUse",
                Some("invoke_subagent"),
                None,
            );
            follow(
                &mut subagents,
                &[("subagent", "c1"), ("subagentType", "coder")],
                "SubagentStart",
                None,
                None,
            );
            follow(
                &mut subagents,
                &[
                    ("toolDescription", "write the lexer"),
                    ("toolSubagentType", "coder"),
                ],
                "PreToolUse",
                Some("invoke_subagent"),
                None,
            );
            // The turn ends with both going on: c1 runs, c2 is yet to start.
            follow(&mut subagents, stop_args, "Stop", None, None);
            assert_eq!(subagents.running_count(), 1);
            assert!(subagents.is_launching());
            follow(
                &mut subagents,
                &[("subagent", "c2"), ("subagentType", "coder")],
                "SubagentStart",
                None,
                None,
            );
            assert_eq!(subagents.running_count(), 2);
            for id in ["c1", "c2"] {
                follow(
                    &mut subagents,
                    &[("subagent", id)],
                    "SubagentStop",
                    None,
                    None,
                );
            }
            let now = std::time::Instant::now();
            assert_eq!(
                subagents.awaiting_reports(now),
                2,
                "the agent's next turn gets them"
            );
            // That turn, ending fully idle.
            follow(&mut subagents, &[], "UserPromptSubmit", None, None);
            assert_eq!(subagents.awaiting_reports(now), 0);
            follow(
                &mut subagents,
                &[("fullyIdle", "1")],
                "Stop",
                None,
                Some(Vec::new()),
            );
            assert_eq!(subagents.running_count(), 0);
            assert_eq!(subagents.awaiting_reports(now), 0);
        }
    }

    #[test]
    fn antigravity_stop_without_fully_idle_and_no_subagents_ends_cleanly() {
        use impulse_kit::agents::subagents::Subagents;
        let args = BTreeMap::new();
        let mut subagents = Subagents::default();
        follow_subagents(
            &args,
            Some("agy"),
            "UserPromptSubmit",
            None,
            None,
            "/repo",
            &mut subagents,
        );
        follow_subagents(
            &args,
            Some("agy"),
            "Stop",
            None,
            None,
            "/repo",
            &mut subagents,
        );
        let now = std::time::Instant::now();
        assert_eq!(subagents.running_count(), 0);
        assert!(!subagents.is_launching());
        assert_eq!(subagents.awaiting_reports(now), 0);
    }

    #[test]
    fn finished_antigravity_subagent_drops_its_pending_notes() {
        let mut notes = vec![
            (None, "parent note".into()),
            (Some("c1".into()), "c1 note 1".into()),
            (Some("c2".into()), "c2 note".into()),
            (Some("c1".into()), "c1 note 2".into()),
        ];
        drop_pending_notes(&mut notes, "c1");
        assert_eq!(
            notes,
            vec![
                (None, "parent note".into()),
                (Some("c2".into()), "c2 note".into()),
            ]
        );
    }

    #[test]
    fn failed_antigravity_subagent_call_clears_pending_launch() {
        use impulse_kit::agents::subagents::Subagents;
        let args = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let mut subagents = Subagents::default();
        follow_subagents(
            &args(&[
                ("toolDescription", "write parser"),
                ("toolSubagentType", "coder"),
            ]),
            Some("agy"),
            "PreToolUse",
            Some("invoke_subagent"),
            None,
            "/repo",
            &mut subagents,
        );
        assert!(subagents.is_launching());
        follow_subagents(
            &args(&[
                ("toolDescription", "write parser"),
                ("toolSubagentType", "coder"),
                ("toolError", "1"),
            ]),
            Some("agy"),
            "PostToolUse",
            Some("invoke_subagent"),
            None,
            "/repo",
            &mut subagents,
        );
        assert!(!subagents.is_launching());
    }

    #[test]
    fn antigravity_merge_ask_enters_needs_input_and_clears_on_tool_or_invocation() {
        use impulse_kit::agents::state_machine::{AgentEvent, AgentStateMachine};
        let t0 = std::time::Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut machine = AgentStateMachine::new(t0);
        machine.handle(AgentEvent::Hook(AgentHook::PromptSubmitted), at(1));
        assert_eq!(machine.state(), AgentState::Working);

        // Impulse returns agy_ask for run_command.
        assert!(machine.handle(AgentEvent::Hook(agy_merge_ask_hook()), at(2)));
        assert_eq!(machine.state(), AgentState::NeedsInput);

        // Another tool finishing doesn't clear it.
        let edit_done =
            hook_events::hook(Some("agy"), "PostToolUse", Some("edit_file"), None).unwrap();
        assert!(!machine.handle(AgentEvent::Hook(edit_done), at(3)));
        assert_eq!(machine.state(), AgentState::NeedsInput);

        // Approved run_command finishing clears it back to Working.
        let cmd_done =
            hook_events::hook(Some("agy"), "PostToolUse", Some("run_command"), None).unwrap();
        assert!(machine.handle(AgentEvent::Hook(cmd_done), at(4)));
        assert_eq!(machine.state(), AgentState::Working);

        // Denied run_command moving to the next PreInvocation also clears it.
        assert!(machine.handle(AgentEvent::Hook(agy_merge_ask_hook()), at(5)));
        assert_eq!(machine.state(), AgentState::NeedsInput);
        let next_call = hook_events::hook_with(
            Some("agy"),
            "PreInvocation",
            None,
            None,
            hook_events::Details {
                invocation: Some(1),
                termination: None,
            },
        )
        .unwrap();
        assert!(machine.handle(AgentEvent::Hook(next_call), at(6)));
        assert_eq!(machine.state(), AgentState::Working);
    }

    #[test]
    fn settings_turn_tools_off() {
        let mut settings = impulse_kit::settings::Settings::default();
        assert!(disabled_mcp_tools(&settings).is_empty());
        settings.agent_tool_terminal_output = "off".into();
        settings.agent_task_creation = "off".into();
        settings.agent_task_notifications = "off".into();
        assert_eq!(
            disabled_mcp_tools(&settings),
            vec![
                "create_task",
                "list_command_blocks",
                "get_block_output",
                "subscribe_task",
            ]
        );
    }

    #[test]
    fn relative_times_read_in_words() {
        let now = SystemTime::now();
        assert_eq!(relative_time(now - Duration::from_secs(1)), "1 second ago");
        assert_eq!(
            relative_time(now - Duration::from_secs(180)),
            "3 minutes ago"
        );
        assert_eq!(
            relative_time(now - Duration::from_secs(7200)),
            "2 hours ago"
        );
    }
}
