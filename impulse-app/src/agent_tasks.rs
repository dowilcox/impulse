//! Agents and tasks over the control socket (the Swift `TaskAwareness`'
//! `handleTasksCommand`, `AgentTaskRequests` and the project part of
//! `AgentWorkspaceCommands`): `impulse tasks` lists the repository's
//! workspaces, `show` one in detail and `wait` until its agent stops (and
//! has answered the messages sent to it; `send` and `reply` are
//! `agent_messages`'); `new`,
//! `finish` and `archive` go through the same steps as the user's own New
//! Task, Finish Task and Archive Task, and ask the user first
//! (`agent_task_creation` says when New Task may skip the sheet). Each
//! request waits for the outcome, so the agent hears what happened rather
//! than guessing. `impulse project` answers the project settings the user
//! trusts.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::FutureExt as _;
use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, EntityId, Window};
use impulse_kit::agents::event_log::{read_last_turn, AgentEventKind};
use impulse_kit::agents::known_agents::{self, AgentKind};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::agents::task_requests::{self, Decision, Request, Setting};
use impulse_kit::git::ended_tasks::EndedTask;
use impulse_kit::git::task_registry::{self, TaskRecord, TaskRegistry};
use impulse_protocol::agent_tools::{
    Commit, Detected, ProjectScripts, ProjectSummary, TaskDetail, TaskListing, WaitAnswer,
    WaitedTask, Workspace,
};
use impulse_protocol::command::{Command, Target, Tasks};
use impulse_protocol::control::{ControlRequest, ControlResponse, BRIEF_LIMIT};
use serde::Serialize;

use crate::agent_hooks::{build_listing_of, fill_agents};
use crate::agent_messages::{
    agent_panes, agents_at, folder_busy, follow_task, follow_task_for_finish, resolve_anywhere,
    start_waiting, stop_waiting, Answering, Resolved,
};
use crate::settings_store::SettingsStore;
use crate::task_finish::{Status, TaskFinishView};
use crate::task_sheet::{AgentRequest, Outcome, TaskSheet};
use crate::tasks::{self, toast, ToastKind};
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workspace::{Kind, Surface};

type Reply = async_channel::Sender<ControlResponse>;

fn send(reply: &Reply, response: ControlResponse) {
    let _ = reply.try_send(response);
}

fn failure(reply: &Reply, message: impl Into<String>) {
    send(reply, ControlResponse::failure(message));
}

/// Text, with `value` as JSON data for the MCP server.
fn with_data<T: Serialize>(ok: bool, text: String, value: &T) -> ControlResponse {
    ControlResponse {
        ok,
        message: Some(text),
        data: serde_json::to_vec(value).ok(),
    }
}

fn name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn repo_root(path: &str) -> Option<String> {
    impulse_git::branches::repo_root(path).map(|r| r.trim_end_matches('/').to_string())
}

fn not_a_repository(place: &str) -> String {
    format!("{place} isn't in a git repository.")
}

thread_local! {
    /// Windows with an agent's New Task sheet up: one request at a time.
    static ASKING: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Tasks being created without asking, by repository (main checkout),
    /// which the limit counts before they're in the registry.
    static CREATING: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
    /// Creations that have finished (their record written, or failed), by
    /// repository: one that finishes between a request's reading of the
    /// registry and its decision is in neither, so the limit counts these
    /// too (`Creations`).
    static FINISHED: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
}

fn creating(main: &str, delta: i64) -> usize {
    CREATING.with(|c| {
        let mut c = c.borrow_mut();
        let count = c.entry(main.to_string()).or_default();
        *count = (*count as i64 + delta).max(0) as usize;
        *count
    })
}

/// Agents' tasks being created without asking, as a request sees them
/// across the time it reads the registry off the main thread: taken
/// (`start`) before that read, counted (`count`) at the decision. Every
/// creation is counted at least once: still under way then (`CREATING`),
/// finished before the read (in the registry), or finished since `start`
/// (`FINISHED`). One finishing while the registry is read may count twice,
/// which only errs toward asking.
struct Creations(HashMap<String, usize>);

impl Creations {
    fn start() -> Self {
        Creations(FINISHED.with(|f| f.borrow().clone()))
    }

    /// What the limit adds to the registry's count for `main`.
    fn count(&self, main: &str) -> usize {
        let finished = FINISHED.with(|f| f.borrow().get(main).copied().unwrap_or(0));
        creating(main, 0) + finished.saturating_sub(self.0.get(main).copied().unwrap_or(0))
    }

    /// A creation for `main` ended: it's out of `CREATING` and counted in
    /// `FINISHED`, both at once on the main thread.
    fn finished(main: &str) {
        creating(main, -1);
        FINISHED.with(|f| *f.borrow_mut().entry(main.to_string()).or_default() += 1);
    }
}

/// Whether a request comes from inside an agent's task: where it says it
/// runs (`caller_root`, whose repository's registry is `registry`), or the
/// caller's workspace (a `cd` doesn't leave it), which may be a task of
/// another repository and is looked up in that one's own registry. A chain
/// of agents' tasks always asks first, whichever repository it reaches.
fn from_agent_task(
    caller_root: &str,
    registry: Option<&TaskRegistry>,
    workspace_root: Option<&str>,
) -> bool {
    let in_registry = |path: &str| {
        registry
            .and_then(|r| r.record_for_path(path))
            .is_some_and(TaskRecord::is_from_agent)
    };
    in_registry(caller_root)
        || workspace_root.is_some_and(|workspace| {
            in_registry(workspace)
                || tasks::record_for_path(workspace).is_some_and(|r| r.is_from_agent())
        })
}

/// The agent `id` names (by id or command), or why not.
fn agent_named(id: &str) -> Result<&'static AgentKind, String> {
    known_agents::built_in()
        .iter()
        .find(|k| k.id == id || k.names.iter().any(|n| n == id))
        .ok_or_else(|| {
            let known: Vec<&str> = known_agents::built_in()
                .iter()
                .map(|k| k.id.as_str())
                .collect();
            format!(
                "Impulse doesn't know an agent called {id}. It knows {}.",
                known.join(", ")
            )
        })
}

/// One workspace in detail (`impulse tasks show`, get_task), of the
/// repository at `cwd`. Off the main thread.
pub fn task_detail(workspace: Workspace, cwd: &str, trusted: bool) -> TaskDetail {
    let mut detail = TaskDetail::new(workspace);
    // Read now, and the count with it: the listing's may be from a moment ago.
    let snapshot = impulse_git::snapshot(&detail.workspace.path, false);
    detail.workspace.uncommitted = snapshot
        .as_ref()
        .map_or(0, |s| s.changed_file_count() as i64);
    detail.uncommitted_files = tasks::uncommitted(snapshot.as_ref()).into_iter().collect();
    let workspace = &detail.workspace;
    if workspace.is_main_checkout {
        return detail;
    }
    let Some(caller_root) = repo_root(cwd) else {
        return detail;
    };
    let main = tasks::main_checkout_root(&caller_root);
    let Some(record) =
        tasks::registry(&main).and_then(|r| r.record_for_path(&detail.workspace.path).cloned())
    else {
        return detail;
    };
    let branch = format!("refs/heads/{}", record.branch);
    if let Some(base) = record.base_ref() {
        use impulse_git::operations;
        if let Some(merge_base) = operations::merge_base(&base, &branch, &main, trusted) {
            let mut changed = operations::changed_paths(&merge_base, &branch, &main, trusted);
            changed.sort();
            detail.changed_files = changed;
        }
        detail.commits = operations::commits_ahead(&branch, &base, &main, TaskDetail::COMMIT_LIMIT)
            .into_iter()
            .map(|(id, subject)| Commit { id, subject })
            .collect();
        detail.more_commits =
            (detail.workspace.ahead.unwrap_or(0) - detail.commits.len() as i64).max(0);
        // A branch with no commits of its own isn't "merged".
        let head = impulse_git::scoped_diff::resolve_commit(&main, &branch);
        detail.merged = Some(
            head.is_some()
                && head != record.start
                && operations::is_merged(&branch, &base, &main, trusted),
        );
    }
    detail.slot = record.slot;
    if let (Some(slot), Some(config)) = (record.slot, tasks::project_config(&main)) {
        if !config.ports.is_empty() {
            detail.ports = impulse_kit::project::task_environment::ports(
                &config.ports,
                slot,
                config.port_offset,
            )
            .unwrap_or_default();
        }
    }
    if let Some(common) = impulse_git::branches::common_git_directory(&main) {
        detail.brief = task_requests::read_brief(&detail.workspace.name, &common);
        if let Some(saved) = read_last_turn(&common, &detail.workspace.name) {
            if detail.last_message.is_none() {
                detail.last_message = saved.last_message;
            }
            if detail.turn_ended.is_none() {
                detail.turn_ended = saved.turn_ended;
            }
            if detail.last_tool.is_none() {
                detail.last_tool = saved.last_tool;
            }
        }
    }
    detail
}

/// One step of an agent's Finish, as it hears it.
#[derive(Serialize)]
struct FinishStep {
    step: String,
    status: String,
    text: String,
}

/// Where an agent's Finish stopped, as data.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishAnswer {
    task: String,
    steps: Vec<FinishStep>,
    /// The step it stopped at, if it stopped before the end.
    stopped_at: Option<String>,
    waiting_for_user: bool,
    finished: bool,
}

/// What an agent whose Finish waits for the user hears about the rest.
const TOLD_LATER: &str =
    "Impulse sends you a note here once the task is archived, so there's no need to wait or check for it.";

/// Where an agent's Finish stopped, step by step: whether that's an ok
/// answer, its text, and the same as data.
fn finish_answer(
    task: &str,
    already_merged: bool,
    resumes: bool,
    told: bool,
    report: Vec<(String, Status, String)>,
) -> (bool, String, FinishAnswer) {
    let mut steps = Vec::new();
    let mut stopped_at = None;
    let mut waiting = false;
    for (title, status, plan) in report {
        let (status, text) = match status {
            Status::Pending => ("pending", plan),
            Status::Running(text) => ("running", text),
            Status::Done(text) => ("done", text),
            Status::Skipped(text) => ("skipped", text),
            Status::Failed(text) => {
                stopped_at = stopped_at.or(Some(title.clone()));
                ("failed", text)
            }
            Status::Waiting(text) => {
                stopped_at = stopped_at.or(Some(title.clone()));
                waiting = true;
                ("waiting for the user", text)
            }
        };
        steps.push(FinishStep {
            step: title,
            status: status.into(),
            text,
        });
    }
    let finished = stopped_at.is_none() && !resumes;
    let lines: Vec<String> = steps
        .iter()
        .map(|s| format!("{}: {}. {}", s.step, s.status, s.text))
        .collect();
    let mut text = lines.join("\n");
    if waiting {
        text = format!(
            "{}{}\n\n{text}",
            if already_merged {
                "Already merged; the user cleans it up from the Finish tab."
            } else {
                "Ready to land; the user lands it from the Finish tab."
            },
            if told {
                format!(" {TOLD_LATER}")
            } else {
                String::new()
            }
        );
    } else if let Some(step) = &stopped_at {
        text =
            format!("Finish stopped at {step}. Fix that, then call finish_task again.\n\n{text}");
    } else {
        text = format!("Finished {task}.\n\n{text}");
    }
    let ok = stopped_at.is_none() || waiting;
    (
        ok,
        text,
        FinishAnswer {
            task: task.into(),
            steps,
            stopped_at,
            waiting_for_user: waiting,
            finished,
        },
    )
}

/// For agents whose command takes no first prompt: type the brief in once
/// the agent is up in `terminal`, after the setup script has run, giving
/// up after ten minutes. It's submitted only when the agent reported its
/// prompt ready (a hook): an agent merely found running may be showing a
/// start-up question (trusting the folder) that a Return would answer, so
/// then the user sends it.
pub(crate) fn type_brief_when_agent_starts(
    brief: String,
    terminal: Entity<TerminalView>,
    cx: &mut App,
) {
    let terminal = terminal.downgrade();
    cx.spawn(async move |cx: &mut AsyncApp| {
        for _ in 0..600 {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let ready = terminal.update(cx, |t, _| {
                t.agent.agent.is_some()
                    && matches!(t.agent.state(), Some(AgentState::Idle | AgentState::Done))
            });
            match ready {
                Err(_) => return,
                Ok(false) => continue,
                Ok(true) => {}
            }
            // Its prompt may still be drawing. Re-verify both that the agent is
            // still running and still Idle/Done (not NeedsInput or Working)
            // before pasting so a brief never runs in the shell or answers a
            // start-up confirmation prompt.
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            enum BriefAttempt {
                Sent,
                Gone,
                Busy,
            }
            let attempt = terminal.update(cx, |t, cx| {
                if t.agent.agent.is_none() {
                    return BriefAttempt::Gone;
                }
                if !matches!(t.agent.state(), Some(AgentState::Idle | AgentState::Done)) {
                    return BriefAttempt::Busy;
                }
                t.agent.next_turn_origin = Some(crate::agent_tracker::TurnOrigin::InitialBrief);
                let submit = t.agent.ready_reported();
                if t.paste_into_program(&brief, submit, cx) {
                    BriefAttempt::Sent
                } else {
                    BriefAttempt::Busy
                }
            });
            match attempt {
                Err(_) | Ok(BriefAttempt::Sent | BriefAttempt::Gone) => return,
                Ok(BriefAttempt::Busy) => continue,
            }
        }
    })
    .detach();
}

/// Wire parent follower tracking, startup grace window, initial brief origin,
/// and `TaskCreated` event log entry when an agent-requested task is created.
fn follow_created(
    heard: &Option<Outcome>,
    launched_agent: bool,
    has_brief: bool,
    terminal: Option<&Entity<TerminalView>>,
    workbench: &mut Workbench,
    cx: &mut Context<Workbench>,
) {
    let Some(Outcome::Created { path, branch }) = heard else {
        return;
    };
    if let Some(terminal) = terminal {
        follow_task(path, terminal, Some((cx.entity_id(), workbench)), cx);
    }
    let canonical = task_registry::canonical(path);
    if launched_agent && has_brief {
        crate::agent_messages::mark_task_briefed(&canonical);
    }
    let mut started_agent_terminal = false;
    if launched_agent {
        if let Some(ws) = workbench.workspaces.iter().find(|w| {
            w.kind == Kind::Folder
                && task_registry::canonical(&w.root.to_string_lossy()) == canonical
        }) {
            for task_term in ws.all_surfaces().filter_map(Surface::terminal) {
                started_agent_terminal = true;
                if has_brief {
                    task_term.update(cx, |t, _| {
                        t.agent.next_turn_origin =
                            Some(crate::agent_tracker::TurnOrigin::InitialBrief);
                        t.agent.turn_origin = crate::agent_tracker::TurnOrigin::InitialBrief;
                    });
                }
            }
        }
    }
    if started_agent_terminal {
        crate::agent_messages::mark_task_starting(&canonical);
    }
    let creator_pane = terminal.map(|t| t.read(cx).agent.id.clone());
    crate::agent_messages::emit_folder_event(
        AgentEventKind::TaskCreated,
        &canonical,
        creator_pane.as_deref(),
        None,
        None,
        Some(format!("Created task {branch}")),
        Vec::new(),
    );
}

/// An archived task, as get_task answers about it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EndedAnswer {
    name: String,
    state: &'static str,
    #[serde(flatten)]
    task: EndedTask,
}

impl Workbench {
    /// Why the main checkout's files can't move now: an agent there is
    /// mid-turn.
    pub(crate) fn move_blocker(&self, root: &str, cx: &Context<Self>) -> Option<String> {
        let agent = self.working_agents_in(root, None, cx).into_iter().next()?;
        Some(format!(
            "{agent} is working in {}, so its files can't move until it finishes its turn.",
            name_of(root)
        ))
    }

    /// `impulse tasks` and `impulse project`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_tasks_control(
        &mut self,
        request: &ControlRequest,
        terminal: Option<Entity<TerminalView>>,
        cwd: Option<String>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = "Run this inside an Impulse terminal.";
        let Some(cwd) = cwd else {
            return failure(&reply, inside);
        };
        let args = &request.arguments;
        if request.command == "project" {
            if terminal.is_none() {
                return failure(&reply, inside);
            }
            return self.project_summary(cwd, args.contains_key("json"), reply, cx);
        }
        // The repository the request is about: the caller's, or another one
        // it names (`--repo`, the tools' `repository`) by any of its
        // checkouts. Task names may be absolute paths too.
        let place = match args
            .get("repository")
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
        {
            Some(path) if !Path::new(path).is_absolute() => {
                return failure(
                    &reply,
                    "The repository is named by the absolute path of one of its checkouts.",
                )
            }
            Some(path) => path.trim_end_matches('/').to_string(),
            None => cwd.clone(),
        };
        if args.contains_key("wait") {
            let Command::Tasks(Tasks::Wait { tasks, timeout }) = request.parsed() else {
                return failure(&reply, "usage: impulse tasks wait <task>|--main");
            };
            if tasks.is_empty() {
                return failure(&reply, "usage: impulse tasks wait <task>|--main");
            }
            let caller = terminal.as_ref().map(|t| t.read(cx).agent.id.clone());
            return self.wait_for_task(
                tasks,
                caller,
                place,
                timeout,
                args.contains_key("json"),
                reply,
                cx,
            );
        }
        if args.contains_key("subscribe") {
            return self.subscribe_task_control(request, place, terminal, reply, window, cx);
        }
        if args.contains_key("events") {
            return self.poll_agent_events_control(request, place, reply, cx);
        }
        if args.contains_key("send") {
            return self.send_task_message(request, place, terminal, reply, window, cx);
        }
        if args.contains_key("reply") {
            return self.task_reply(request, place, terminal, reply, window, cx);
        }
        if let Some(name) = args.get("show").cloned() {
            return self.show_task(
                name,
                place,
                cwd,
                args.contains_key("json"),
                reply,
                window,
                cx,
            );
        }
        if args.contains_key("new") {
            return self.request_task_from_agent(request, place, cwd, terminal, reply, window, cx);
        }
        if let Some(name) = args.get("finish").cloned() {
            return self.finish_task_from_agent(name, place, terminal, reply, window, cx);
        }
        if let Some(name) = args.get("archive").cloned() {
            return self.archive_task_from_agent(name, place, terminal, reply, window, cx);
        }
        let json = args.contains_key("json");
        let missing = not_a_repository(&place);
        self.task_listing(
            place,
            cwd,
            window,
            cx,
            move |_, listing, _, _| match listing {
                Some(listing) => send(
                    &reply,
                    ControlResponse::answer(&listing, listing.text(), json),
                ),
                None => failure(&reply, missing),
            },
        );
    }

    /// The workspaces of the repository at `place` as `impulse tasks` shows
    /// them, from the point of view of the workspace at `caller`: worked out
    /// off the main thread, with the agents filled in on it.
    fn task_listing(
        &mut self,
        place: String,
        caller: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Workbench, Option<TaskListing>, &mut Window, &mut Context<Workbench>)
            + 'static,
    ) {
        let work = cx.background_spawn(async move { build_listing_of(&place, &caller) });
        cx.spawn_in(window, async move |workbench, cx| {
            let mut listing = work.await;
            // Every window's agents, outside any window's update.
            if let Some(listing) = listing.as_mut() {
                let _ = cx.update(|_, cx| fill_agents(listing, cx));
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                then(workbench, listing, window, cx)
            });
        })
        .detach();
    }

    /// `impulse tasks show <task>` (get_task): a task of the repository at
    /// `place`, or the one whose folder `name` is.
    #[allow(clippy::too_many_arguments)]
    fn show_task(
        &mut self,
        name: String,
        place: String,
        caller: String,
        json: bool,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = name.trim().trim_end_matches('/').to_string();
        let by_path = Path::new(&name).is_absolute();
        // Where an archived task is looked for: its own folder is gone.
        let asked_from = place.clone();
        let place = if by_path { name.clone() } else { place };
        let missing = not_a_repository(&place);
        let repository = place.clone();
        // No such task: one that was archived is told of, else `message`.
        let gone = {
            let name = name.clone();
            move |message: String, reply: Reply, cx: &mut Context<Workbench>| {
                cx.background_spawn(async move {
                    let Some(task) = tasks::ended_task(&asked_from, &name) else {
                        return failure(&reply, message);
                    };
                    let text = tasks::describe_ended(&task);
                    let answer = EndedAnswer {
                        name: task.name().to_string(),
                        state: "archived",
                        task,
                    };
                    send(&reply, ControlResponse::answer(&answer, text, json));
                })
                .detach();
            }
        };
        self.task_listing(
            place,
            caller,
            window,
            cx,
            move |workbench, listing, _, cx| {
                let Some(listing) = listing else {
                    return gone(missing, reply, cx);
                };
                let folder = by_path
                    .then(|| repo_root(&name).map(|root| task_registry::canonical(&root)))
                    .flatten();
                let Some(workspace) = listing.workspaces.into_iter().find(|w| match &folder {
                    Some(folder) => &w.path == folder,
                    None => w.name == name || w.branch.as_deref() == Some(name.as_str()),
                }) else {
                    let message = if by_path {
                        format!("{name} is neither a task nor a repository's main checkout.")
                    } else {
                        format!("impulse tasks: no task named {name}")
                    };
                    return gone(message, reply, cx);
                };
                // Git reads in a folder that isn't trusted run no hooks or filters.
                let trusted = workbench.trust.is_trusted(&workspace.path);
                let live_agents =
                    agents_at(&workspace.path, Some((cx.entity_id(), &*workbench)), cx);
                let chosen_live = live_agents
                    .iter()
                    .find(|a| a.state == AgentState::NeedsInput)
                    .or_else(|| {
                        live_agents.iter().find(|a| {
                            matches!(a.state, AgentState::Working | AgentState::NeedsInput)
                        })
                    })
                    .or_else(|| live_agents.first())
                    .cloned();
                let agents = agent_panes(&live_agents);
                cx.background_spawn(async move {
                    let mut detail = task_detail(workspace, &repository, trusted);
                    if let Some(live) = chosen_live {
                        detail.needs_input = live.state == AgentState::NeedsInput;
                        detail.requested_tool = live.requested_tool.clone();
                        if live.last_tool.is_some() {
                            detail.last_tool = live.last_tool;
                        }
                        if live.turn_ended.is_some() {
                            detail.turn_ended = live.turn_ended;
                        }
                        if live.last_message.is_some() {
                            detail.last_message = live.last_message;
                        }
                    } else {
                        if detail.last_message.is_none() {
                            detail.last_message = detail.workspace.last_message.clone();
                        }
                        if detail.turn_ended.is_none() {
                            detail.turn_ended = detail.workspace.turn_ended.clone();
                        }
                        if detail.last_tool.is_none() {
                            detail.last_tool = detail.workspace.last_tool.clone();
                        }
                    }
                    detail.agents = agents;
                    send(
                        &reply,
                        ControlResponse::answer(&detail, detail.text(), json),
                    );
                })
                .detach();
            },
        );
    }

    /// Answer once the agents of one of `tasks` stop working and every
    /// message sent to it is answered (event-driven wakeup <50 ms), break
    /// early if a waited task pauses on `NeedsInput`, or stop after `timeout`
    /// seconds (`wait_for_task`).
    #[allow(clippy::too_many_arguments)]
    fn wait_for_task(
        &mut self,
        tasks: Vec<Target>,
        caller: Option<String>,
        cwd: String,
        timeout: Option<f64>,
        json: bool,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        let lookup = cx.background_spawn(async move {
            let mut found: Vec<(Resolved, Option<String>)> = Vec::new();
            for task in &tasks {
                let resolved = resolve_anywhere(&cwd, task)?;
                if !found.iter().any(|(f, _)| f.folder == resolved.folder) {
                    let common = (!resolved.is_main)
                        .then(|| impulse_git::branches::common_git_directory(&resolved.main))
                        .flatten();
                    found.push((resolved, common));
                }
            }
            Ok::<_, String>(found)
        });
        cx.spawn(async move |_, cx| {
            let found = match lookup.await {
                Ok(found) => found,
                Err(message) => return failure(&reply, message),
            };
            let one_repository = found.iter().all(|(f, _)| f.main == found[0].0.main);
            let labels: Vec<String> = found
                .iter()
                .map(|(f, _)| match (one_repository, f.is_main) {
                    (true, _) => f.name.clone(),
                    (false, true) => format!("{} (main checkout)", f.repository),
                    (false, false) => format!("{}/{}", f.repository, f.name),
                })
                .collect();
            let folders: Vec<String> = found.iter().map(|(f, _)| f.folder.clone()).collect();
            let inspect = |cx: &mut AsyncApp| {
                cx.update(|cx| {
                    folders
                        .iter()
                        .map(|f| {
                            let is_busy = folder_busy(f, cx);
                            let live = agents_at(f, None, cx);
                            let input_agent = live
                                .iter()
                                .find(|a| a.state == AgentState::NeedsInput)
                                .cloned();
                            let has_working = live.iter().any(|a| a.state == AgentState::Working);
                            let paused_on_input = input_agent.is_some() && !has_working;
                            (is_busy, paused_on_input, live)
                        })
                        .collect::<Vec<_>>()
                })
            };
            let answer = |stopped: bool,
                          focus_idx: Option<usize>,
                          lead: String,
                          snapshot: Vec<(bool, bool, Vec<crate::agent_messages::AgentTerminal>)>,
                          cx: &mut AsyncApp| {
                let read_keys: Vec<Option<(String, String)>> = found
                    .iter()
                    .map(|(f, common)| common.as_ref().map(|c| (c.clone(), f.name.clone())))
                    .collect();
                let found_ref = found.clone();
                let labels_ref = labels.clone();
                let reply_ref = reply.clone();
                let bg = cx.background_executor().spawn(async move {
                    read_keys
                        .into_iter()
                        .map(|key| key.and_then(|(common, name)| read_last_turn(&common, &name)))
                        .collect::<Vec<_>>()
                });
                async move {
                    let saved_turns = bg.await;
                    let mut waited: Vec<WaitedTask> = found_ref
                        .iter()
                        .zip(&labels_ref)
                        .zip(&snapshot)
                        .zip(saved_turns)
                        .map(|((((f, _), label), (is_busy, _, live)), saved)| {
                            let primary = live
                                .iter()
                                .find(|a| a.state == AgentState::NeedsInput)
                                .or_else(|| {
                                    live.iter().find(|a| {
                                        matches!(
                                            a.state,
                                            AgentState::Working | AgentState::NeedsInput
                                        )
                                    })
                                })
                                .or_else(|| live.first());
                            WaitedTask {
                                task: label.clone(),
                                path: f.folder.clone(),
                                stopped: !*is_busy,
                                needs_input: primary
                                    .is_some_and(|a| a.state == AgentState::NeedsInput),
                                requested_tool: primary.and_then(|a| a.requested_tool.clone()),
                                last_tool: primary
                                    .and_then(|a| a.last_tool.clone())
                                    .or_else(|| saved.as_ref().and_then(|s| s.last_tool.clone())),
                                turn_ended: primary
                                    .and_then(|a| a.turn_ended.clone())
                                    .or_else(|| saved.as_ref().and_then(|s| s.turn_ended.clone())),
                                last_message: primary
                                    .and_then(|a| a.last_message.clone())
                                    .or_else(|| saved.and_then(|s| s.last_message)),
                                agents: agent_panes(live),
                            }
                        })
                        .collect();
                    let describe = |w: &WaitedTask| {
                        if w.agents.is_empty() {
                            if !stopped && w.turn_ended.is_none() {
                                "starting agent".to_string()
                            } else {
                                "no agent running".to_string()
                            }
                        } else {
                            w.agents
                                .iter()
                                .map(|a| match (a.needs_input, a.requested_tool.as_deref()) {
                                    (true, Some(tool)) => {
                                        format!("{} {} [tool: {tool}]", a.agent, a.state)
                                    }
                                    _ => format!("{} {}", a.agent, a.state),
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    };
                    let mut text = lead;
                    if waited.len() > 1 {
                        for w in &waited {
                            let status = if w.stopped {
                                "stopped"
                            } else if w.needs_input {
                                "needs input"
                            } else {
                                "working"
                            };
                            text += &format!("\n  {}: {} ({})", w.task, status, describe(w));
                        }
                    } else if let Some(w) = waited.first() {
                        text += &format!(" ({}.)", describe(w));
                    }
                    let mut chosen = focus_idx
                        .and_then(|i| waited.get(i))
                        .or_else(|| waited.iter().find(|w| w.stopped))
                        .or_else(|| waited.iter().find(|w| w.needs_input))
                        .or_else(|| waited.first())
                        .cloned()
                        .unwrap_or_default();
                    let value = WaitAnswer {
                        task: chosen.task,
                        stopped,
                        needs_input: chosen.needs_input,
                        requested_tool: chosen.requested_tool,
                        last_tool: chosen.last_tool,
                        turn_ended: chosen.turn_ended,
                        last_message: chosen.last_message.take(),
                        tasks: std::mem::take(&mut waited),
                    };
                    send(&reply_ref, ControlResponse::answer(&value, text, json));
                }
            };
            let stopped_lead =
                |snapshot: &[(bool, bool, Vec<crate::agent_messages::AgentTerminal>)],
                 at_start: bool| {
                    let first = snapshot.iter().position(|(b, _, _)| !*b).unwrap_or(0);
                    let lead = if !Path::new(&folders[first]).exists() {
                        format!(
                            "{}: the task was archived; `impulse tasks show` (get_task) says what became of it.",
                            labels[first]
                        )
                    } else if at_start {
                        format!("{}: no agent is working.", labels[first])
                    } else {
                        format!("{}: its agent stopped working.", labels[first])
                    };
                    (first, lead)
                };
            let needs_input_lead =
                |idx: usize, live: &[crate::agent_messages::AgentTerminal]| -> String {
                    let agent = live.iter().find(|a| a.state == AgentState::NeedsInput);
                    match (
                        agent.map(|a| a.agent.as_str()),
                        agent.and_then(|a| a.requested_tool.as_deref()),
                    ) {
                        (Some(name), Some(tool)) => format!(
                            "{}: {name} is waiting for user permission to use {tool}, so progress is paused.",
                            labels[idx]
                        ),
                        (Some(name), None) => format!(
                            "{}: {name} is waiting for user input, so progress is paused.",
                            labels[idx]
                        ),
                        _ => format!(
                            "{}: waiting for user input, so progress is paused.",
                            labels[idx]
                        ),
                    }
                };

            let record_needs_input_seen =
                |live: &[crate::agent_messages::AgentTerminal], cx: &mut AsyncApp| {
                    if let Some(caller_pane) = caller.as_ref() {
                        cx.update(|cx| {
                            for agent in live.iter().filter(|a| a.state == AgentState::NeedsInput) {
                                agent.terminal.update(cx, |t, _| {
                                    t.agent
                                        .needs_input_notified_panes
                                        .insert(caller_pane.clone());
                                });
                            }
                        });
                    }
                };

            let rx = crate::agent_messages::subscribe_lifecycle();
            let now = inspect(cx);
            if now.iter().any(|(b, _, _)| !*b) {
                let (idx, lead) = stopped_lead(&now, true);
                return answer(true, Some(idx), lead, now, cx).await;
            }
            if let Some(idx) = now.iter().position(|(_, paused, _)| *paused) {
                record_needs_input_seen(&now[idx].2, cx);
                let lead = needs_input_lead(idx, &now[idx].2);
                return answer(false, Some(idx), lead, now, cx).await;
            }
            let mut edges = Vec::new();
            if let Some(caller) = &caller {
                for (folder, label) in folders.iter().zip(&labels) {
                    match cx.update(|cx| start_waiting(caller, folder, cx)) {
                        Ok(edge) => edges.push(edge),
                        Err(why) => {
                            edges.into_iter().for_each(stop_waiting);
                            return answer(false, None, format!("{label}: {why}"), now, cx).await;
                        }
                    }
                }
            }
            let stop_all = |edges: Vec<Option<u64>>| edges.into_iter().for_each(stop_waiting);
            let started = Instant::now();
            loop {
                let wait_slice = match timeout {
                    Some(limit) => {
                        Duration::from_secs_f64((limit - started.elapsed().as_secs_f64()).max(0.01))
                            .min(Duration::from_millis(250))
                    }
                    None => Duration::from_millis(250),
                };
                futures::select_biased! {
                    _ = rx.recv().fuse() => {}
                    _ = cx.background_executor().timer(wait_slice).fuse() => {}
                }
                if reply.is_closed() {
                    return stop_all(edges);
                }
                let now = inspect(cx);
                if now.iter().any(|(b, _, _)| !*b) {
                    stop_all(edges);
                    let (idx, lead) = stopped_lead(&now, false);
                    return answer(true, Some(idx), lead, now, cx).await;
                }
                if let Some(idx) = now.iter().position(|(_, paused, _)| *paused) {
                    stop_all(edges);
                    record_needs_input_seen(&now[idx].2, cx);
                    let lead = needs_input_lead(idx, &now[idx].2);
                    return answer(false, Some(idx), lead, now, cx).await;
                }
                if let Some(timeout) = timeout {
                    if started.elapsed().as_secs_f64() >= timeout {
                        stop_all(edges);
                        let lead = if labels.len() == 1 {
                            format!(
                                "{}: its agent is still working (or has messages to answer) after {} seconds. Wait again, or check on it with get_task.",
                                labels[0], timeout as i64
                            )
                        } else {
                            format!(
                                "All {} are still working (or have messages to answer) after {} seconds. Wait again, or check on them with get_task.",
                                labels.len(),
                                timeout as i64
                            )
                        };
                        return answer(false, None, lead, now, cx).await;
                    }
                }
            }
        })
        .detach();
    }

    // MARK: New Task

    /// `impulse tasks new` / create_task: a task of the repository at
    /// `place`, asked for from `cwd`.
    #[allow(clippy::too_many_arguments)]
    fn request_task_from_agent(
        &mut self,
        request: &ControlRequest,
        place: String,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let args = &request.arguments;
        let title = args
            .get("new")
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        let brief = args.get("brief").cloned().unwrap_or_default();
        if title.is_empty() {
            return failure(&reply, "A task needs a title.");
        }
        if brief.len() > BRIEF_LIMIT {
            return failure(&reply, "The brief holds more than 16 KB.");
        }
        let agent = match args
            .get("agent")
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
        {
            Some(id) => match agent_named(id) {
                Ok(kind) => Some(kind),
                Err(message) => return failure(&reply, message),
            },
            None => None,
        };
        let base = args.get("base").cloned().filter(|b| !b.is_empty());
        let moving = args.contains_key("move");
        let caller_workspace = terminal.as_ref().and_then(|t| {
            let id = t.entity_id();
            self.workspaces.iter().position(|w| {
                w.all_surfaces()
                    .filter_map(Surface::terminal)
                    .any(|s| s.entity_id() == id)
            })
        });
        let caller_workspace_root =
            caller_workspace.map(|i| self.workspaces[i].root.to_string_lossy().into_owned());
        let agent_name = terminal
            .as_ref()
            .and_then(|t| {
                t.read(cx)
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
            })
            .unwrap_or_else(|| "An agent".into());
        struct Looked {
            caller_root: String,
            main: String,
            from_agent_task: bool,
            installed: bool,
            has_settings: bool,
            agent_tasks: usize,
        }
        let (outcome_place, caller_cwd) = (place.clone(), cwd.clone());
        let missing = not_a_repository(&place);
        let creations = Creations::start();
        let work = cx.background_spawn(async move {
            let main = tasks::main_checkout_root(&repo_root(&place)?);
            // The caller may be in another repository, or none.
            let caller_root = repo_root(&cwd).unwrap_or(cwd);
            let registry = tasks::registry(&main);
            let from_agent_task = from_agent_task(
                &caller_root,
                registry.as_ref(),
                caller_workspace_root.as_deref(),
            );
            let installed = agent.is_none_or(|kind| {
                kind.names
                    .first()
                    .and_then(|n| impulse_kit::shell::login::which(n))
                    .is_some()
            });
            Some(Looked {
                has_settings: tasks::load_project_config(&main).is_some(),
                agent_tasks: registry.as_ref().map_or(0, |r| r.agent_task_count()),
                caller_root,
                main,
                from_agent_task,
                installed,
            })
        });
        cx.spawn_in(window, async move |workbench, cx| {
            let Some(looked) = work.await else {
                return failure(&reply, missing);
            };
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if let (Some(agent), false) = (agent, looked.installed) {
                    return failure(
                        &reply,
                        format!("{} isn't installed here (its command isn't on PATH).", agent.display_name),
                    );
                }
                let main = looked.main.clone();
                let place = caller_workspace
                    .and_then(|i| workbench.workspaces.get(i))
                    .map(|w| w.name())
                    .unwrap_or_else(|| name_of(&looked.caller_root));
                let is_main = task_registry::canonical(&looked.caller_root)
                    == task_registry::canonical(&tasks::main_checkout_root(&looked.caller_root));
                let requester = AgentRequest {
                    requested_by: format!(
                        "{agent_name} in {place}{}",
                        if is_main { " (main checkout)" } else { "" }
                    ),
                    from_path: looked.caller_root.clone(),
                };
                let settings = SettingsStore::get(cx).clone();
                let project_trusted =
                    !looked.has_settings || tasks::already_trusted_project_config(&main).is_some();
                let repository = task_registry::canonical(&main);
                let decision = task_requests::decide(
                    Setting::from_setting(&settings.agent_task_creation),
                    settings.agent_task_limit.max(0) as usize,
                    Request {
                        repository_trusted: workbench.trust.is_trusted(&main),
                        project_trusted,
                        agent_tasks: looked.agent_tasks + creations.count(&repository),
                        from_agent_task: looked.from_agent_task,
                        moves_changes: moving,
                    },
                );
                let command = agent.and_then(|a| a.names.first().cloned()).unwrap_or_default();
                let (outcome, heard) = async_channel::bounded::<Outcome>(1);
                match decision {
                    Decision::Refuse(reason) => failure(&reply, reason),
                    Decision::Ask => {
                        // The sheet branches from the repository the request
                        // names: the caller's workspace when it's that one,
                        // else one open on it.
                        let in_repository = |w: &crate::workspace::Workspace| {
                            w.kind == Kind::Folder
                                && repo_root(&w.root.to_string_lossy())
                                    .map(|r| task_registry::canonical(&tasks::main_checkout_root(&r)))
                                    .as_deref()
                                    == Some(repository.as_str())
                        };
                        let index = caller_workspace
                            .filter(|i| in_repository(&workbench.workspaces[*i]))
                            .or_else(|| workbench.workspaces.iter().position(in_repository));
                        let Some(index) = index else {
                            return failure(
                                &reply,
                                format!(
                                    "{} isn't open in this Impulse window, so a task can't be started there. Open it first with open_workspace (impulse workspaces open {}).",
                                    name_of(&main),
                                    main
                                ),
                            );
                        };
                        if !crate::agent_notify::app_in_front(cx) {
                            window.request_attention();
                        }
                        if crate::agent_requests::uses_inbox_prompts(cx) {
                            let can_approve = !moving;
                            let summary =
                                Some(brief.trim().to_string()).filter(|b| !b.is_empty());
                            let cancel_reply = reply.clone();
                            let decline_reply = reply.clone();
                            let close_reply = reply.clone();
                            let review_action: crate::agent_requests::RequestAction = {
                                let (repository, title, command, base, requester, brief) = (
                                    repository.clone(),
                                    title.clone(),
                                    command.clone(),
                                    base.clone(),
                                    requester.clone(),
                                    brief.clone(),
                                );
                                let (outcome_place, caller_cwd, terminal, reply) = (
                                    outcome_place.clone(),
                                    caller_cwd.clone(),
                                    terminal.clone(),
                                    reply.clone(),
                                );
                                Box::new(move |workbench, window, cx| {
                                    let index = workbench.workspaces.iter().position(|w| {
                                        w.kind == Kind::Folder
                                            && repo_root(&w.root.to_string_lossy())
                                                .map(|r| {
                                                    task_registry::canonical(
                                                        &tasks::main_checkout_root(&r),
                                                    )
                                                })
                                                .as_deref()
                                                == Some(repository.as_str())
                                    });
                                    let Some(index) = index else {
                                        return failure(
                                            &reply,
                                            "The repository's workspace was closed before the task was reviewed.",
                                        );
                                    };
                                    let (outcome, heard) = async_channel::bounded::<Outcome>(1);
                                    let has_brief = !brief.trim().is_empty();
                                    let sheet = workbench.present_agent_task(
                                        index,
                                        &title,
                                        &command,
                                        base.as_deref(),
                                        moving,
                                        requester,
                                        &brief,
                                        outcome,
                                        window,
                                        cx,
                                    );
                                    cx.spawn_in(window, async move |workbench, cx| {
                                        let heard = heard.recv().await.ok();
                                        let answered = workbench.update_in(cx, |w, window, cx| {
                                            let launched_agent = sheet.as_ref().is_some_and(|s| {
                                                !s.read(cx).command.trim().is_empty()
                                            });
                                            follow_created(
                                                &heard,
                                                launched_agent,
                                                has_brief,
                                                terminal.as_ref(),
                                                w,
                                                cx,
                                            );
                                            w.reply_with_outcome(
                                                heard,
                                                true,
                                                outcome_place,
                                                caller_cwd,
                                                reply.clone(),
                                                window,
                                                cx,
                                            )
                                        });
                                        if answered.is_err() {
                                            failure(&reply, "The window closed.");
                                        }
                                    })
                                    .detach();
                                })
                            };
                            let approve_action: Option<crate::agent_requests::RequestAction> =
                                can_approve.then(|| {
                                    let (main, repository, title, command, base, requester, brief) = (
                                        main.clone(),
                                        repository.clone(),
                                        title.clone(),
                                        command.clone(),
                                        base.clone(),
                                        requester.clone(),
                                        brief.clone(),
                                    );
                                    let (outcome_place, caller_cwd, terminal, reply) = (
                                        outcome_place.clone(),
                                        caller_cwd.clone(),
                                        terminal.clone(),
                                        reply.clone(),
                                    );
                                    Box::new(move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| {
                                        creating(&repository, 1);
                                        let (outcome, heard) = async_channel::bounded::<Outcome>(1);
                                        let has_brief = !brief.trim().is_empty();
                                        let launched_agent = !command.trim().is_empty();
                                        workbench.create_task_without_asking(
                                            &main,
                                            &title,
                                            &command,
                                            base.as_deref(),
                                            requester,
                                            &brief,
                                            outcome,
                                            window,
                                            cx,
                                        );
                                        cx.spawn_in(window, async move |workbench, cx| {
                                            let heard = heard.recv().await.ok();
                                            Creations::finished(&repository);
                                            let answered = workbench.update_in(cx, |w, window, cx| {
                                                follow_created(
                                                    &heard,
                                                    launched_agent,
                                                    has_brief,
                                                    terminal.as_ref(),
                                                    w,
                                                    cx,
                                                );
                                                w.reply_with_outcome(
                                                    heard,
                                                    false,
                                                    outcome_place,
                                                    caller_cwd,
                                                    reply.clone(),
                                                    window,
                                                    cx,
                                                )
                                            });
                                            if answered.is_err() {
                                                failure(&reply, "The window closed.");
                                            }
                                        })
                                        .detach();
                                    }) as crate::agent_requests::RequestAction
                                });
                            let pending = crate::agent_requests::PendingRequest::new(
                                crate::agent_requests::RequestKind::NewTask,
                                format!("New task · {title}"),
                                requester.requested_by.clone(),
                                Some(main.clone()),
                                summary,
                                "Review…",
                                can_approve.then_some("Approve"),
                                "Decline",
                                move || cancel_reply.is_closed(),
                                review_action,
                                approve_action,
                                Box::new(move |_, _, _| {
                                    failure(&decline_reply, "The user declined: no task was created.");
                                }),
                                move || failure(&close_reply, "The window closed."),
                            );
                            workbench.enqueue_agent_request(pending, window, cx);
                            return;
                        }
                        let me = cx.entity().entity_id();
                        if !ASKING.with(|a| a.borrow_mut().insert(me)) {
                            return failure(
                                &reply,
                                "Another task request is waiting for the user. Try again once they've answered it.",
                            );
                        }
                        // The question is in this window: make sure it's seen.
                        if let Some(terminal) = &terminal {
                            terminal.update(cx, |t, cx| t.request_attention(cx));
                        }
                        let has_brief = !brief.trim().is_empty();
                        let sheet = workbench.present_agent_task(
                            index, &title, &command, base.as_deref(), moving, requester, &brief, outcome,
                            window, cx,
                        );
                        cx.spawn_in(window, async move |workbench, cx| {
                            let heard = heard.recv().await.ok();
                            ASKING.with(|a| a.borrow_mut().remove(&me));
                            let answered = workbench.update_in(cx, |w, window, cx| {
                                let launched_agent = sheet
                                    .as_ref()
                                    .is_some_and(|s| !s.read(cx).command.trim().is_empty());
                                follow_created(&heard, launched_agent, has_brief, terminal.as_ref(), w, cx);
                                w.reply_with_outcome(heard, true, outcome_place, caller_cwd, reply.clone(), window, cx)
                            });
                            if answered.is_err() {
                                failure(&reply, "The window closed.");
                            }
                        })
                        .detach();
                    }
                    Decision::Create => {
                        creating(&repository, 1);
                        let has_brief = !brief.trim().is_empty();
                        let launched_agent = !command.trim().is_empty();
                        workbench.create_task_without_asking(
                            &main, &title, &command, base.as_deref(), requester, &brief, outcome, window,
                            cx,
                        );
                        cx.spawn_in(window, async move |workbench, cx| {
                            let heard = heard.recv().await.ok();
                            Creations::finished(&repository);
                            let answered = workbench.update_in(cx, |w, window, cx| {
                                follow_created(&heard, launched_agent, has_brief, terminal.as_ref(), w, cx);
                                w.reply_with_outcome(heard, false, outcome_place, caller_cwd, reply.clone(), window, cx)
                            });
                            if answered.is_err() {
                                failure(&reply, "The window closed.");
                            }
                        })
                        .detach();
                    }
                }
            });
        })
        .detach();
    }

    /// How an agent's request ended, as its answer: the new task as
    /// `impulse tasks show` describes it, seen from the caller's workspace.
    /// No outcome is the user's no only when they were `asked`.
    #[allow(clippy::too_many_arguments)]
    fn reply_with_outcome(
        &mut self,
        heard: Option<Outcome>,
        asked: bool,
        place: String,
        cwd: String,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, branch) = match heard {
            None if asked => return failure(&reply, "The user declined: no task was created."),
            None => return failure(&reply, "The task wasn't created."),
            Some(Outcome::Failed(message)) => {
                return failure(&reply, format!("The task wasn't created: {message}"))
            }
            Some(Outcome::Created { path, branch }) => (path, branch),
        };
        let wanted = task_registry::canonical(&path);
        let repository = place.clone();
        self.task_listing(place, cwd, window, cx, move |workbench, listing, _, cx| {
            let workspace =
                listing.and_then(|l| l.workspaces.into_iter().find(|w| w.path == wanted));
            let Some(workspace) = workspace else {
                return send(
                    &reply,
                    ControlResponse::ok_message(format!("Started task {branch} in {path}.")),
                );
            };
            let trusted = workbench.trust.is_trusted(&path);
            cx.background_spawn(async move {
                let detail = task_detail(workspace, &repository, trusted);
                let text = format!("Started task {branch}.\n\n{}", detail.text());
                send(&reply, with_data(true, text, &detail));
            })
            .detach();
        });
    }

    /// The New Task sheet for an agent's request, prefilled with who asked
    /// and the brief, from the repository of the workspace at `index`.
    #[allow(clippy::too_many_arguments)]
    fn present_agent_task(
        &mut self,
        index: usize,
        title: &str,
        command: &str,
        base: Option<&str>,
        moving: bool,
        requester: AgentRequest,
        brief: &str,
        outcome: async_channel::Sender<Outcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TaskSheet>> {
        let Some(root) = self.task_repository(Some(index)) else {
            // The user was never asked.
            let _ = outcome.try_send(Outcome::Failed(
                "the workspace is no longer a repository's".into(),
            ));
            return None;
        };
        let blocker = self.move_blocker(&root, cx);
        let (palette, workbench, trusted) = (
            self.palette.clone(),
            cx.entity().downgrade(),
            self.trust.is_trusted(&root),
        );
        let sheet = cx.new(|cx| {
            let mut sheet = TaskSheet::new(root, moving, palette, workbench, trusted, window, cx);
            sheet.agent_request = Some(requester);
            sheet.command = command.to_string();
            sheet.explicit_command = Some(command.to_string());
            sheet.outcome = Some(outcome);
            sheet.move_blocker = blocker;
            sheet.prefill(title, base, brief, window, cx);
            sheet
        });
        self.show_task_sheet(sheet.clone(), window, cx);
        Some(sheet)
    }

    /// `agent_task_creation = trusted_projects`: what New Task would make,
    /// without the sheet, then a toast with Undo.
    #[allow(clippy::too_many_arguments)]
    fn create_task_without_asking(
        &mut self,
        root: &str,
        title: &str,
        command: &str,
        base: Option<&str>,
        requester: AgentRequest,
        brief: &str,
        outcome: async_channel::Sender<Outcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (palette, workbench) = (self.palette.clone(), cx.entity().downgrade());
        let sheet = cx.new(|cx| {
            // It fetches nothing on its own: it isn't waited for.
            let mut sheet = TaskSheet::new(
                root.to_string(),
                false,
                palette,
                workbench,
                false,
                window,
                cx,
            );
            sheet.agent_request = Some(requester);
            sheet.command = command.to_string();
            sheet.explicit_command = Some(command.to_string());
            sheet.outcome = Some(outcome);
            sheet.without_asking = true;
            sheet.prefill(title, base, brief, window, cx);
            sheet
        });
        // Once the branches and copies are looked up.
        cx.spawn_in(window, async move |workbench, cx| {
            for _ in 0..600 {
                if sheet.read_with(cx, |s, _| !s.is_loading()) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                sheet.update(cx, |s, _| s.is_creating = true);
                workbench.create_task(sheet, window, cx)
            });
        })
        .detach();
    }

    /// The toast after a task was made without asking: who started it,
    /// with Open and Undo.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn announce_agent_task(
        &mut self,
        who: String,
        root: &str,
        path: &str,
        branch: &str,
        start: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open: tasks::Run = {
            let (workbench, path) = (cx.entity().downgrade(), path.to_string());
            Rc::new(move |window, cx| {
                let _ = workbench.update(cx, |w, cx| {
                    if let Some(index) = w.workspace_at(&path) {
                        w.activate_workspace(index, window, cx);
                    }
                });
            })
        };
        let undo: tasks::Run = {
            let (workbench, root, path, branch) = (
                cx.entity().downgrade(),
                root.to_string(),
                path.to_string(),
                branch.to_string(),
            );
            Rc::new(move |window, cx| {
                let _ = workbench.update(cx, |w, cx| {
                    w.undo_agent_task(&path, &branch, &root, start.clone(), window, cx)
                });
            })
        };
        crate::toasts::show(
            window,
            cx,
            crate::toasts::Toast::success(format!("{who} started task {branch}."))
                .action("Open", open)
                .action("Undo", undo),
        );
    }

    /// Undo of a task created without asking: close its workspace, archive
    /// its folder (whatever it holds is kept in a snapshot), and delete its
    /// branch when nothing was committed on it.
    fn undo_agent_task(
        &mut self,
        path: &str,
        branch: &str,
        root: &str,
        start: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.workspace_at(path) {
            let id = self.workspaces[index].id;
            if !self.close_workspace_for_task(id, window, cx) {
                return;
            }
        }
        let trust = self.trust.clone();
        let work = {
            let (path, branch, root) = (path.to_string(), branch.to_string(), root.to_string());
            cx.background_spawn(async move {
                let mut removed =
                    crate::task_cleanup::remove_task(&path, &branch, true, None, &trust);
                // Only while it's still where it started: nothing was committed.
                let deleted = removed.result.is_ok()
                    && start.is_some_and(|start| {
                        let deleted =
                            impulse_git::operations::delete_branch_at(&branch, &start, &root)
                                .is_ok();
                        if let (true, Ok(task)) = (deleted, &mut removed.result) {
                            task.deleted_branch_commit = Some(start);
                        }
                        deleted
                    });
                if let Ok(task) = &mut removed.result {
                    task.note_ended(None, None);
                }
                (removed.result, deleted)
            })
        };
        let branch = branch.to_string();
        cx.spawn_in(window, async move |workbench, cx| {
            let (result, deleted) = work.await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                workbench.refresh_task_states(cx);
                if let Ok(task) = &result {
                    workbench.tell_task_ended(task, cx);
                }
                match result {
                    Err(error) => toast(
                        window,
                        cx,
                        ToastKind::Warning,
                        format!("Couldn't undo {branch}"),
                        Some(error),
                        None,
                    ),
                    Ok(_) if deleted => toast(
                        window,
                        cx,
                        ToastKind::Success,
                        format!("Removed task {branch}."),
                        None,
                        None,
                    ),
                    Ok(archived) => {
                        let restore = workbench.restore_action(vec![archived], cx);
                        toast(
                            window,
                            cx,
                            ToastKind::Success,
                            format!("Archived {branch}. The branch is kept."),
                            None,
                            Some(("Undo", restore)),
                        )
                    }
                }
            });
        })
        .detach();
    }

    // MARK: Finish and archive

    /// The task `name` (folder or branch) of the repository at `place`, or
    /// the one whose folder `name` is, and its workspace in this window,
    /// opened if it isn't.
    fn agent_task_workspace(
        &mut self,
        name: String,
        place: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Workbench, Result<usize, String>, &mut Window, &mut Context<Workbench>)
            + 'static,
    ) {
        let lookup = {
            let name = name.clone();
            cx.background_spawn(async move {
                let name = name.trim().trim_end_matches('/');
                let record = if Path::new(name).is_absolute() {
                    repo_root(name)
                        .and_then(|root| tasks::registry(&root)?.record_for_path(&root).cloned())
                } else {
                    repo_root(&place)
                        .and_then(|root| tasks::registry(&root))
                        .and_then(|registry| registry.record_named(name).cloned())
                };
                record.ok_or_else(|| {
                    tasks::ended_note(&place, name)
                        .unwrap_or_else(|| format!("impulse tasks: no task named {name}"))
                })
            })
        };
        cx.spawn_in(window, async move |workbench, cx| {
            let record = lookup.await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let record = match record {
                    Ok(record) => record,
                    Err(message) => return then(workbench, Err(message), window, cx),
                };
                if let Some(index) = workbench.workspace_at(&record.path) {
                    return then(workbench, Ok(index), window, cx);
                }
                if !Path::new(&record.path).exists() {
                    return then(
                        workbench,
                        Err(format!("{name}'s folder is gone.")),
                        window,
                        cx,
                    );
                }
                let index = workbench.open_task_workspace_with_focus(
                    Path::new(&record.path),
                    None,
                    false,
                    window,
                    cx,
                );
                then(workbench, Ok(index), window, cx)
            });
        })
        .detach();
    }

    /// `impulse tasks finish` / finish_task: Finish runs up to landing,
    /// then waits for the user. Answers when the run stops.
    fn finish_task_from_agent(
        &mut self,
        name: String,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requester = terminal
            .as_ref()
            .and_then(|t| {
                t.read(cx)
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
            })
            .unwrap_or_else(|| "An agent".into());
        let requester_terminal = terminal.as_ref().map(|t| t.entity_id());
        self.agent_task_workspace(
            name.clone(),
            cwd,
            window,
            cx,
            move |workbench, found, window, cx| {
                let index = match found {
                    Ok(index) => index,
                    Err(message) => return failure(&reply, message),
                };
                let root = workbench.workspaces[index]
                    .root
                    .to_string_lossy()
                    .into_owned();
                // A task named by its path is answered about by its name.
                let name = if Path::new(&name).is_absolute() {
                    name_of(&root)
                } else {
                    name
                };
                let Some(view) = workbench.open_finish_task_in_background(index, window, cx) else {
                    return failure(&reply, format!("Finish Task couldn't open for {name}."));
                };
                if !crate::agent_notify::app_in_front(cx) {
                    window.request_attention();
                }
                // A run you started yourself goes on as you started it; the
                // agent hears where it stops.
                view.update(cx, |v, _| {
                    if !v.is_running {
                        v.stops_before_landing = Some(requester.clone());
                        v.requested_by = Some(requester);
                        v.background_run = true;
                        v.requester_terminal = requester_terminal;
                    }
                });
                // The user lands it later: the agent hears then, unless it
                // runs in the task itself, whose terminals go with it (and
                // only then did this turn call finish_task on its own task).
                let told = terminal.as_ref().is_some_and(|terminal| {
                    let inside = workbench.workspaces[index]
                        .all_surfaces()
                        .filter_map(Surface::terminal)
                        .any(|t| t.entity_id() == terminal.entity_id());
                    if inside {
                        terminal.update(cx, |t, _| {
                            t.agent.called_finish_this_turn = true;
                        });
                        false
                    } else {
                        follow_task_for_finish(
                            &root,
                            terminal,
                            Some((cx.entity_id(), workbench)),
                            cx,
                        )
                    }
                });
                workbench.answer_when_finish_stops(view, name, told, reply, window, cx);
            },
        );
    }

    /// Start the Finish once it has loaded (unless it runs already), then
    /// answer where it stops; `told` when the caller gets a note once the
    /// task is archived.
    fn answer_when_finish_stops(
        &mut self,
        view: Entity<TaskFinishView>,
        name: String,
        told: bool,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = view.downgrade();
        cx.spawn_in(window, async move |workbench, cx| {
            let closed = || {
                ControlResponse::failure(format!(
                    "The Finish tab for {name} was closed before it stopped."
                ))
            };
            loop {
                match view.read_with(cx, |v, _| v.is_loading()) {
                    Err(_) => return send(&reply, closed()),
                    Ok(true) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await
                    }
                    Ok(false) => break,
                }
            }
            let Some(entity) = view.upgrade() else {
                return send(&reply, closed());
            };
            let problem = workbench.update_in(cx, |workbench, window, cx| {
                let (unavailable, running, landing, merged, main) = {
                    let v = entity.read(cx);
                    (
                        v.unavailable(),
                        v.is_running,
                        v.has_landing(),
                        v.is_already_merged(),
                        v.main_name_text(),
                    )
                };
                let needs_choice = !running && !landing && !merged && unavailable.is_none();
                let problem = unavailable.or_else(|| {
                    (!running && !landing && !merged).then(|| {
                        format!(
                            "This is the first Finish in {main}, so the user has to choose how work lands there. The Finish tab is open for them.{}",
                            if told { format!(" {TOLD_LATER}") } else { String::new() }
                        )
                    })
                });
                if problem.is_some() {
                    if needs_choice {
                        workbench.announce_finish_outcome(&entity, window, cx);
                    }
                    entity.update(cx, |v, cx| {
                        if !v.is_running {
                            v.stops_before_landing = None;
                            v.requester_terminal = None;
                            if !needs_choice {
                                v.requested_by = None;
                            }
                            cx.notify();
                        }
                    });
                } else if !running {
                    workbench.start_finish(entity.clone(), window, cx);
                }
                problem
            });
            match problem {
                Err(_) => return send(&reply, closed()),
                Ok(Some(problem)) => return failure(&reply, problem),
                Ok(None) => {}
            }
            loop {
                let stopped = view.read_with(cx, |v, _| {
                    (!v.is_running).then(|| {
                        finish_answer(&v.task_name(), v.is_already_merged(), v.resumes(), told, v.step_report())
                    })
                });
                match stopped {
                    Err(_) => return send(&reply, closed()),
                    Ok(Some((ok, text, answer))) => {
                        let caller_gone = reply.is_closed();
                        if let Some(entity) = view.upgrade() {
                            let _ = workbench.update_in(cx, |workbench, window, cx| {
                                if caller_gone {
                                    entity.update(cx, |v, _| v.requester_terminal = None);
                                }
                                workbench.announce_finish_outcome(&entity, window, cx);
                            });
                        }
                        return send(&reply, with_data(ok, text, &answer));
                    }
                    Ok(None) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(300))
                            .await
                    }
                }
            }
        })
        .detach();
    }

    /// `impulse tasks archive` / archive_task: Archive Task, with its
    /// questions and Undo. Answers once it's archived, or the user said no.
    fn archive_task_from_agent(
        &mut self,
        name: String,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requester = terminal
            .as_ref()
            .and_then(|t| {
                t.read(cx)
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
            })
            .unwrap_or_else(|| "An agent".into());
        self.agent_task_workspace(
            name.clone(),
            cwd,
            window,
            cx,
            move |workbench, found, window, cx| {
                let index = match found {
                    Ok(index) => index,
                    Err(message) => return failure(&reply, message),
                };
                let id = workbench.workspaces[index].id;
                let root = workbench.workspaces[index].root.clone();
                // A task named by its path is answered about by its name.
                let name = if Path::new(&name).is_absolute() {
                    name_of(&root.to_string_lossy())
                } else {
                    name
                };
                if !crate::agent_notify::app_in_front(cx) {
                    window.request_attention();
                }
                if crate::agent_requests::uses_inbox_prompts(cx) {
                    let main = tasks::main_checkout_root(&root.to_string_lossy());
                    let cancel_reply = reply.clone();
                    let decline_reply = reply.clone();
                    let close_reply = reply.clone();
                    let decline_name = name.clone();
                    let close_name = name.clone();
                    let review_name = name.clone();
                    let review_root = root.clone();
                    let review_action: crate::agent_requests::RequestAction =
                        Box::new(move |workbench, window, cx| {
                            let idx = workbench
                                .workspaces
                                .iter()
                                .position(|w| w.id == id)
                                .or_else(|| workbench.workspace_at(&review_root.to_string_lossy()));
                            let Some(idx) = idx else {
                                if !review_root.exists() {
                                    return send(
                                        &reply,
                                        ControlResponse::ok_message(format!(
                                            "Archived {review_name}. Its branch is kept."
                                        )),
                                    );
                                }
                                return failure(
                                    &reply,
                                    format!(
                                        "{review_name}'s workspace was closed before archiving."
                                    ),
                                );
                            };
                            workbench.start_agent_archive(
                                idx,
                                review_name,
                                terminal,
                                reply,
                                window,
                                cx,
                            );
                        });
                    let pending = crate::agent_requests::PendingRequest::new(
                        crate::agent_requests::RequestKind::ArchiveTask,
                        format!("Archive task · {name}"),
                        requester,
                        Some(main),
                        Some(format!("Remove worktree {name} (branch kept)")),
                        "Review…",
                        None,
                        "Decline",
                        move || cancel_reply.is_closed(),
                        review_action,
                        None,
                        Box::new(move |_, _, _| {
                            failure(
                                &decline_reply,
                                format!("{decline_name} wasn't archived: the user declined."),
                            );
                        }),
                        move || {
                            failure(
                                &close_reply,
                                format!("The window closed before {close_name} was archived."),
                            )
                        },
                    );
                    workbench.enqueue_agent_request(pending, window, cx);
                    return;
                }
                workbench.start_agent_archive(index, name, terminal, reply, window, cx);
            },
        );
    }

    fn start_agent_archive(
        &mut self,
        index: usize,
        name: String,
        terminal: Option<Entity<TerminalView>>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.workspaces[index].id;
        let root = self.workspaces[index].root.clone();
        // This answer tells the caller, so it gets no note as well.
        let folder = task_registry::canonical(&root.to_string_lossy());
        let caller = terminal.map(|t| t.read(cx).agent.id.clone());
        self.archive_task(index, window, cx);
        // Archive Task took it on (or said why not, in the window).
        if !crate::task_cleanup::is_archiving(id) {
            return failure(
                &reply,
                format!("{name} can't be archived now (Impulse says why in its window)."),
            );
        }
        let answering = Answering::start(folder, caller);
        // It asks first; once it's past the questions the workspace
        // closes and the folder goes once the archive script (up to two
        // minutes) has run.
        cx.spawn(async move |workbench, cx| {
            let mut closed_at: Option<Instant> = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if reply.is_closed() {
                    return;
                }
                if !root.exists() {
                    answering.answered();
                    return send(
                        &reply,
                        ControlResponse::ok_message(format!(
                            "Archived {name}. Its branch is kept, and the user can Undo."
                        )),
                    );
                }
                let open = workbench.read_with(cx, |w, _| w.workspaces.iter().any(|w| w.id == id));
                let Ok(open) = open else {
                    return failure(&reply, format!("The window closed before {name} was archived."));
                };
                if crate::task_cleanup::is_archiving(id) {
                    continue;
                }
                if open {
                    // Declined, or stopped (a repository inside it, say).
                    return failure(
                        &reply,
                        format!(
                            "{name} wasn't archived: the user declined, or Impulse said why in its window."
                        ),
                    );
                }
                let since = *closed_at.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(300) {
                    return failure(
                        &reply,
                        format!(
                            "{name}'s workspace closed, but its folder is still there (Impulse says why in its window)."
                        ),
                    );
                }
            }
        })
        .detach();
    }

    // MARK: Project settings

    /// `impulse project` / get_project_config: the settings the user
    /// trusts, and what Impulse found in the repository itself.
    fn project_summary(&mut self, cwd: String, json: bool, reply: Reply, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move {
            let root = repo_root(&cwd).unwrap_or(cwd);
            let main = tasks::main_checkout_root(&root);
            let loaded = tasks::load_project_config(&root);
            let slot = tasks::record_for_path(&root).and_then(|r| r.slot);
            let exists = |name: &str| Path::new(&main).join(name).exists();
            let installs: Vec<(&str, &str)> = impulse_kit::project::detector::INSTALL_COMMANDS
                .iter()
                .filter(|(lock, _)| exists(lock))
                .copied()
                .collect();
            let detected = Detected {
                lock_files: installs.iter().map(|(lock, _)| lock.to_string()).collect(),
                install: installs
                    .iter()
                    .map(|(_, command)| command.to_string())
                    .collect(),
                compose_file: impulse_kit::project::compose_file::FILE_NAMES
                    .iter()
                    .find(|name| exists(name))
                    .map(|name| name.to_string()),
            };
            let trusted = tasks::already_trusted_project_config(&root).is_some();
            (root, main, loaded, slot, detected, trusted)
        });
        cx.spawn(async move |_, _| {
            let (_, main, loaded, slot, detected, trusted) = work.await;
            let relative = |path: &str| {
                path.strip_prefix(&format!("{main}/"))
                    .unwrap_or(path)
                    .to_string()
            };
            let summary = match loaded {
                None => ProjectSummary::new(
                    None,
                    true,
                    Vec::new(),
                    slot,
                    detected,
                    Some("No Impulse project settings (.impulse/project.toml) in this repository.".into()),
                ),
                Some(loaded) => {
                    let files: Vec<String> = loaded.sources().iter().map(|s| relative(&s.path)).collect();
                    match &loaded.config {
                        Err(_) => ProjectSummary::new(
                            None,
                            false,
                            files,
                            slot,
                            detected,
                            Some("The project settings don't parse, so nothing from them is listed.".into()),
                        ),
                        Ok(config) => {
                            let scripts = ProjectScripts {
                                check_script: config.check_script.clone(),
                                setup_script: config.setup_script.clone(),
                                archive_script: config.archive_script.clone(),
                                actions: config
                                    .actions
                                    .iter()
                                    .map(|a| (a.name.clone(), a.command.clone()))
                                    .collect(),
                                on_change: config.on_change.clone(),
                                env_file: config.env_file.clone(),
                                ports: config.ports.clone(),
                                port_offset: config.port_offset,
                            };
                            ProjectSummary::new(
                                Some(&scripts),
                                trusted,
                                files,
                                slot,
                                detected,
                                (!trusted).then(|| {
                                    "The user hasn't trusted these project settings yet, so their commands aren't listed: only what Impulse found itself.".to_string()
                                }),
                            )
                        }
                    }
                }
            };
            send(&reply, ControlResponse::answer(&summary, summary.text(), json));
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agents_task_in_another_repository_still_counts_as_a_chain() {
        let git = |dir: &Path, args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        let base = std::env::temp_dir().join(format!("impulse-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        let (a, b) = (base.join("a"), base.join("b"));
        for repo in [&a, &b] {
            std::fs::create_dir_all(repo).unwrap();
            git(repo, &["init", "-q"]);
            git(repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        }
        // An agent's task of repository a.
        git(
            &a,
            &["worktree", "add", "-q", "-b", "fix", "../a.worktrees/fix"],
        );
        let task = base.join("a.worktrees/fix").to_string_lossy().into_owned();
        let common = impulse_git::branches::common_git_directory(&a.to_string_lossy()).unwrap();
        TaskRegistry::update(&common, |r| {
            r.add(TaskRecord {
                created_by: Some("agent".into()),
                ..TaskRecord::new(task.clone(), "fix")
            })
        })
        .unwrap();
        // Its agent asks from repository b (it `cd`ed there): b's registry
        // knows nothing of it, a's does.
        let b_root = b.to_string_lossy().into_owned();
        let b_registry = tasks::registry(&b_root);
        assert!(!from_agent_task(&b_root, b_registry.as_ref(), None));
        assert!(from_agent_task(&b_root, b_registry.as_ref(), Some(&task)));
        // And from inside the task itself.
        let a_registry = tasks::registry(&task);
        assert!(from_agent_task(&task, a_registry.as_ref(), None));
        // A workspace that's no agent's task isn't one.
        assert!(!from_agent_task(
            &b_root,
            b_registry.as_ref(),
            Some(&a.to_string_lossy())
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_creation_finishing_while_the_registry_is_read_still_counts() {
        let main = "/repo/limit-race";
        // Another request's creation is under way when this one starts.
        creating(main, 1);
        let creations = Creations::start();
        assert_eq!(creations.count(main), 1);
        // It finishes (its record written) after this request read the
        // registry, before this request decides: counted all the same.
        Creations::finished(main);
        assert_eq!(creations.count(main), 1);
        // A later request reads the registry after it: only there.
        assert_eq!(Creations::start().count(main), 0);
        // One started and finished entirely in between is counted too.
        let creations = Creations::start();
        creating(main, 1);
        Creations::finished(main);
        assert_eq!(creations.count(main), 1);
    }

    #[test]
    fn agents_are_named_by_id_or_command() {
        assert_eq!(agent_named("claude").map(|k| k.id.as_str()), Ok("claude"));
        let unknown = agent_named("hal").unwrap_err();
        assert!(unknown.starts_with("Impulse doesn't know an agent called hal. It knows claude, "));
    }

    #[test]
    fn a_finish_that_waits_says_the_user_lands_it() {
        let report = vec![
            (
                "Commit".to_string(),
                Status::Done("Everything is committed.".into()),
                String::new(),
            ),
            (
                "Merge into main".to_string(),
                Status::Waiting(
                    "Claude Code asked to finish fix. Click Continue to land it in main.".into(),
                ),
                String::new(),
            ),
            (
                "Clean up".to_string(),
                Status::Pending,
                "Archives the task.".into(),
            ),
        ];
        let (ok, text, answer) = finish_answer("fix", false, true, false, report.clone());
        assert!(ok);
        assert!(text.starts_with(
            "Ready to land; the user lands it from the Finish tab.\n\nCommit: done. Everything is committed.\n"
        ));
        assert!(text.ends_with("Clean up: pending. Archives the task."));
        assert_eq!(answer.stopped_at.as_deref(), Some("Merge into main"));
        assert!(answer.waiting_for_user && !answer.finished);
        let json = serde_json::to_value(&answer).unwrap();
        assert_eq!(json["waitingForUser"], true);
        assert_eq!(json["steps"][1]["status"], "waiting for the user");
        let (_, text, _) = finish_answer("fix", false, true, true, report);
        assert!(text.starts_with(
            "Ready to land; the user lands it from the Finish tab. Impulse sends you a note here once the task is archived,"
        ));
    }

    #[test]
    fn a_failed_finish_says_where_and_a_done_one_says_so() {
        let failed = vec![(
            "Check".to_string(),
            Status::Failed("Failed (exit status 1).".into()),
            String::new(),
        )];
        let (ok, text, _) = finish_answer("fix", false, true, true, failed);
        assert!(!ok);
        assert!(text.starts_with("Finish stopped at Check. Fix that, then call finish_task again."));
        let done = vec![(
            "Clean up".to_string(),
            Status::Done("Archived.".into()),
            String::new(),
        )];
        let (ok, text, answer) = finish_answer("fix", false, false, true, done);
        assert!(ok && answer.finished);
        assert!(text.starts_with("Finished fix.\n\n"));
    }
}
