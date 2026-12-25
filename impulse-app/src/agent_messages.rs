//! Messages between agents in different workspaces (`impulse tasks send`
//! and `tasks reply`, the MCP server's send_to_task and get_task_reply):
//! finding the agent a message is for, asking the user
//! (`agent_task_messages`), getting it to the agent, and reading its reply.
//!
//! Each agent gets a message the best way it has:
//!
//! - Pi and opencode through Impulse's own extension and plugin, which wait
//!   for messages (`impulse hook <agent> inbox`, a long poll) and hand them
//!   to the agent with its own API, busy or idle, and say so (`--ack`);
//! - Claude Code, and Codex with Impulse's Stop hook, at the end of a turn,
//!   by the Stop hook's answer that keeps the agent going;
//! - any other agent, and Claude Code or Codex while idle, typed into its
//!   prompt as a paste and Return, but only while it's idle and never over
//!   a draft the user has typed (`DraftGuard`).
//!
//! The reply is the agent's last text in the first turn to end after the
//! message reached it, from the Stop its hooks report (or, for an agent
//! without hooks, just the fact that the turn ended). Everything lives in
//! memory for the app's run; nothing survives a restart.
//!
//! Impulse's own notes go the same ways: the agent that started a task, or
//! asked to finish it, hears when the user's Finish or Archive Task has
//! archived it (`Workbench::tell_task_ended`), and if it's brought back.
//!
//! The calls that wait on another agent (`send --wait`, `tasks wait`,
//! `reply --wait`) are edges of one `WaitGraph`; a call that would close a
//! circle answers at once instead of hanging both agents.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{div, prelude::*, px, App, AsyncApp, Context, Entity, EntityId, WeakEntity, Window};
use impulse_kit::agents::state_machine::{AgentHook, AgentState};
use impulse_kit::agents::task_messages::{
    self, typing, AgentActivity, Allowances, Mailbox, Message, Mode, NewMessage, Reply, SavedReply,
    State, TurnEnd, Typing, WaitGraph,
};
use impulse_kit::agents::task_requests::{self, MessageDecision, MessageRequest, MessageSetting};
use impulse_kit::git::task_registry;
use impulse_protocol::agent_tools::{hook_reply, AgentPane, TaskMessage};
use impulse_protocol::command::{Command, Target, Tasks};
use impulse_protocol::control::{ControlRequest, ControlResponse, BRIEF_LIMIT};

use crate::settings_store::SettingsStore;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workspace::{Kind, Surface};

type ReplyTo = async_channel::Sender<ControlResponse>;

/// How long an extension's inbox call waits for a message before it
/// answers with none (and the extension asks again).
const INBOX_POLL: Duration = Duration::from_secs(240);
/// An extension that asked within this long is between two inbox calls:
/// its message waits for the next one rather than being typed in.
const INBOX_GRACE: Duration = Duration::from_secs(20);
/// Stop hooks in a row that may keep an agent going with messages (Claude
/// Code stops honoring them after 8 without a tool call between).
const STOP_BLOCKS: usize = 6;
/// After typing a message, how long before another is typed into the same
/// terminal (its Return lands, and the agent starts its turn).
const TYPING_GAP: Duration = Duration::from_secs(2);
/// How long a send waits for an extension to say it delivered what it was
/// handed, before answering.
const HANDOFF_WAIT: Duration = Duration::from_secs(2);

/// A message waiting for its question while another's is up in the same
/// window: decided again when its turn comes, so what the user allowed for
/// the one before (its sender's further messages) counts.
struct Queued {
    reply: ReplyTo,
    decide: Decide,
}

type Decide = Box<dyn FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

/// One extension's inbox call, waiting for a message.
struct Inbox {
    serial: u64,
    reply: ReplyTo,
}

#[derive(Default)]
struct Store {
    mailbox: Mailbox,
    graph: WaitGraph,
    allowances: Allowances,
    /// Terminals by their agent tracker's id (the panes messages name).
    terminals: HashMap<String, WeakEntity<TerminalView>>,
    inbox: HashMap<String, Inbox>,
    inbox_seen: HashMap<String, Instant>,
    inbox_serial: u64,
    /// Stop hooks in a row that delivered messages, per pane.
    stop_blocks: HashMap<String, usize>,
    /// Panes whose Codex reports turns by Impulse's Stop hook (not only by
    /// its notify program).
    stop_hooks: HashSet<String>,
    /// Panes whose Antigravity a Stop just kept going with messages: the
    /// call to the model that carries on isn't a new turn of the user's.
    continued: HashSet<String>,
    /// Panes where a prompt carried a message in, and the turn hasn't
    /// ended: another prompt there means that turn was stopped.
    prompted: HashSet<String>,
    /// Panes with a message waiting for the user's draft.
    held: HashSet<String>,
    /// When a message was last typed into each pane.
    typed: HashMap<String, Instant>,
    /// Windows with a message's question up.
    asking: HashSet<EntityId>,
    /// Messages whose question comes after the one up, per window.
    queued: HashMap<EntityId, VecDeque<Queued>>,
    /// The panes told when a task is archived, by its folder (canonical):
    /// those whose agent started it or asked to finish it.
    followers: HashMap<String, Vec<String>>,
    /// The panes that heard a task was archived, who hear if it's back.
    told_archived: HashMap<String, Vec<String>>,
    /// Tasks being archived for a pane's own request, whose answer tells it.
    answering_archive: HashMap<String, String>,
    /// Messages let through only because their repository was trusted
    /// (`agent_task_messages` set to trusted_projects), with that
    /// repository's main checkout: checked again before they go.
    by_trust: HashMap<String, String>,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

static ACTIVITY_REV: AtomicU64 = AtomicU64::new(1);

/// Separate revision counter for subagent-only changes (tool updates, starts,
/// stops, clears) so `AgentActivityView` refreshes immediately without busting
/// `Workbench::sync_chrome`'s cached chrome parts on every subagent tool call.
static SUBAGENT_ACTIVITY_REV: AtomicU64 = AtomicU64::new(1);

/// Push-notification channels for open `AgentActivityView`s. Each channel is
/// bounded to 1 so rapid bursts of activity bumps coalesce into a single
/// wakeup without unbounded queueing.
static ACTIVITY_WATCHERS: OnceLock<Mutex<Vec<async_channel::Sender<()>>>> = OnceLock::new();

pub(crate) fn activity_revision() -> u64 {
    ACTIVITY_REV.load(Ordering::Relaxed)
}

/// Combined `(activity, subagent)` revision tracked by `AgentActivityView`.
pub(crate) fn activity_view_revision() -> (u64, u64) {
    (
        ACTIVITY_REV.load(Ordering::Relaxed),
        SUBAGENT_ACTIVITY_REV.load(Ordering::Relaxed),
    )
}

/// Subscribe to coalesced push notifications whenever activity state changes.
/// Dropping the returned receiver automatically unsubscribes on the next event.
pub(crate) fn subscribe_activity() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    if let Ok(mut watchers) = ACTIVITY_WATCHERS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        watchers.retain(|w| !w.is_closed());
        watchers.push(tx);
    }
    rx
}

fn notify_activity_watchers() {
    let Some(lock) = ACTIVITY_WATCHERS.get() else {
        return;
    };
    if let Ok(mut watchers) = lock.lock() {
        watchers.retain(|w| {
            if w.is_closed() {
                return false;
            }
            let _ = w.try_send(());
            true
        });
    }
}

pub(crate) fn bump_activity() {
    ACTIVITY_REV.fetch_add(1, Ordering::Relaxed);
    notify_activity_watchers();
}

/// Notify open `AgentActivityView`s of a subagent state change without bumping
/// `ACTIVITY_REV` (which invalidates workbench chrome parts).
pub(crate) fn bump_subagent_activity() {
    SUBAGENT_ACTIVITY_REV.fetch_add(1, Ordering::Relaxed);
    notify_activity_watchers();
}

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    STORE.with(|store| f(&mut store.borrow_mut()))
}

// MARK: Live activity snapshot (for AgentActivityView)

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MessageDeliveryStatus {
    AwaitingApproval,
    Queued,
    WaitingOnDraft,
    HandedOut,
    Delivered,
    Replied,
    Declined,
    Failed(String),
}

impl MessageDeliveryStatus {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::AwaitingApproval => "Awaiting approval",
            Self::Queued => "Queued",
            Self::WaitingOnDraft => "Waiting on draft",
            Self::HandedOut => "Delivering",
            Self::Delivered => "Delivered",
            Self::Replied => "Replied",
            Self::Declined => "Declined",
            Self::Failed(_) => "Failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActivityMessage {
    pub id: String,
    pub sender_pane: String,
    pub sender_label: String,
    pub target_pane: String,
    pub target_label: String,
    pub target_agent: String,
    pub body_preview: String,
    pub reply_preview: Option<String>,
    pub status: MessageDeliveryStatus,
    pub waiting_for: Option<String>,
    pub is_note: bool,
    pub sent: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActivityWait {
    pub wait_id: u64,
    pub waiter_pane: String,
    pub waiter_label: String,
    pub target_pane: String,
    pub target_label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActivitySnapshot {
    pub messages: Vec<ActivityMessage>,
    pub waits: Vec<ActivityWait>,
}

fn compact_preview(text: &str, max_chars: usize) -> String {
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

/// Concise human label for a pane id from open workspaces when available.
fn pane_labels_from_app(cx: &App) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    for (workbench, _) in crate::session::workbenches(cx) {
        let workbench = workbench.read(cx);
        for workspace in &workbench.workspaces {
            let ws_name = workspace.name();
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                let tracker = &terminal.read(cx).agent;
                let label = match &tracker.agent {
                    Some(agent) => format!("{ws_name} ({})", agent.display_name),
                    None => ws_name.clone(),
                };
                labels.insert(tracker.id.clone(), label);
            }
        }
    }
    labels
}

fn snapshot_with_labels(store: &Store, labels: &HashMap<String, String>) -> ActivitySnapshot {
    let label_for = |pane: &str, fallback: &str| -> String {
        if let Some(live) = labels.get(pane) {
            return live.clone();
        }
        if !fallback.is_empty() {
            return fallback.to_string();
        }
        if pane.is_empty() {
            "Impulse".to_string()
        } else {
            short(pane)
        }
    };

    let messages = store
        .mailbox
        .all()
        .iter()
        .rev()
        .map(|m| {
            let status = match &m.state {
                State::AwaitingApproval => MessageDeliveryStatus::AwaitingApproval,
                State::Queued if store.held.contains(&m.target) => {
                    MessageDeliveryStatus::WaitingOnDraft
                }
                State::Queued => MessageDeliveryStatus::Queued,
                State::HandedOut => MessageDeliveryStatus::HandedOut,
                State::Delivered => MessageDeliveryStatus::Delivered,
                State::Answered(_) => MessageDeliveryStatus::Replied,
                State::Declined => MessageDeliveryStatus::Declined,
                State::Failed(why) => MessageDeliveryStatus::Failed(why.clone()),
            };
            let reply_preview = match &m.state {
                State::Answered(reply) => {
                    let described = reply.describe(&m.agent);
                    let trimmed = compact_preview(&described, 180);
                    (!trimmed.is_empty()).then_some(trimmed)
                }
                _ => None,
            };
            let target_fallback = if m.target_name.is_empty() {
                m.agent.clone()
            } else {
                format!("{} ({})", m.target_name, m.agent)
            };
            let sender_fallback = if m.sender_label.is_empty() {
                "Impulse".to_string()
            } else {
                m.sender_label.clone()
            };
            ActivityMessage {
                id: m.id.clone(),
                sender_pane: m.sender.clone(),
                sender_label: label_for(&m.sender, &sender_fallback),
                target_pane: m.target.clone(),
                target_label: label_for(&m.target, &target_fallback),
                target_agent: m.agent.clone(),
                body_preview: compact_preview(&m.body, 180),
                reply_preview,
                status,
                waiting_for: m.waiting_for.clone(),
                is_note: m.note_about.is_some(),
                sent: m.sent,
            }
        })
        .collect();

    let waits = store
        .graph
        .edges()
        .iter()
        .map(|(wait_id, waiter, target)| ActivityWait {
            wait_id: *wait_id,
            waiter_pane: waiter.clone(),
            waiter_label: label_for(waiter, ""),
            target_pane: target.clone(),
            target_label: label_for(target, ""),
        })
        .collect();

    ActivitySnapshot { messages, waits }
}

/// Lightweight counts for the always-visible titlebar Agent Activity button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActivityCounts {
    pub messages: usize,
    pub waits: usize,
    pub held: usize,
}

/// Allocation-free summary counts of recent inter-agent messages, active waits,
/// and messages held for a user draft.
pub(crate) fn activity_counts() -> ActivityCounts {
    STORE.with(|store| {
        let s = store.borrow();
        let held = s
            .mailbox
            .all()
            .iter()
            .filter(|m| m.state == State::Queued && s.held.contains(&m.target))
            .count();
        ActivityCounts {
            messages: s.mailbox.all().len(),
            waits: s.graph.edges().len(),
            held,
        }
    })
}

/// Read-only snapshot of recent inter-agent messages (newest first) and active
/// `WaitGraph` edges, enriched with live workspace/agent labels.
pub(crate) fn activity_snapshot(cx: &App) -> ActivitySnapshot {
    let labels = pane_labels_from_app(cx);
    STORE.with(|store| snapshot_with_labels(&store.borrow(), &labels))
}

/// Read-only snapshot without needing a GPUI `App` (used by unit tests).
#[cfg(test)]
pub(crate) fn activity_snapshot_raw() -> ActivitySnapshot {
    let labels = HashMap::new();
    STORE.with(|store| snapshot_with_labels(&store.borrow(), &labels))
}

/// Look up a live terminal by its agent tracker's pane id.
pub(crate) fn terminal_for_pane(pane: &str, cx: &App) -> Option<Entity<TerminalView>> {
    if pane.is_empty() {
        return None;
    }
    if let Some(terminal) = STORE.with(|s| s.borrow().terminals.get(pane).and_then(|w| w.upgrade()))
    {
        return Some(terminal);
    }
    for (workbench, _) in crate::session::workbenches(cx) {
        let workbench = workbench.read(cx);
        for workspace in &workbench.workspaces {
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                if terminal.read(cx).agent.id == pane {
                    return Some(terminal.clone());
                }
            }
        }
    }
    None
}

fn send(reply: &ReplyTo, response: ControlResponse) {
    let _ = reply.try_send(response);
}

fn failure(reply: &ReplyTo, message: impl Into<String>) {
    send(reply, ControlResponse::failure(message));
}

fn name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn short(pane: &str) -> String {
    pane.to_lowercase().chars().take(8).collect()
}

/// The text as the agent gets it: no control characters but tab and line
/// ends, as a paste carries them.
fn cleaned(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|c| matches!(c, '\t' | '\n') || !impulse_kit::shell::quoting::is_control(*c))
        .collect()
}

fn describe_state(state: AgentState) -> &'static str {
    match state {
        AgentState::Working => "working",
        AgentState::NeedsInput => "needs input",
        AgentState::Done => "finished",
        _ => "idle",
    }
}

// MARK: Agents and workspaces

/// An agent's terminal in a workspace.
#[derive(Clone)]
pub(crate) struct AgentTerminal {
    pub terminal: Entity<TerminalView>,
    /// Its agent tracker's id.
    pub pane: String,
    pub agent: String,
    pub agent_id: String,
    pub state: AgentState,
}

/// The agents in folder workspaces at `folder`, in every window; `current`
/// is a window being updated, which can't be read from the app.
pub(crate) fn agents_at(
    folder: &str,
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> Vec<AgentTerminal> {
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
                    if state == AgentState::Exited {
                        continue;
                    }
                    agents.push(AgentTerminal {
                        terminal: terminal.clone(),
                        pane: tracker.id.clone(),
                        agent: agent.display_name.clone(),
                        agent_id: agent.id.clone(),
                        state,
                    });
                }
            }
        }
    }
    agents
}

/// The agents in a workspace as `tasks show` lists them.
pub(crate) fn agent_panes(agents: &[AgentTerminal]) -> Vec<AgentPane> {
    agents
        .iter()
        .map(|a| AgentPane {
            pane: short(&a.pane),
            agent: a.agent.clone(),
            state: describe_state(a.state).to_string(),
        })
        .collect()
}

/// A workspace a request names, worked out off the main thread.
#[derive(Clone, Debug)]
pub(crate) struct Resolved {
    pub name: String,
    /// Canonical.
    pub folder: String,
    pub is_main: bool,
    pub main: String,
    pub repository: String,
    pub has_settings: bool,
}

/// The repository of the workspace at `root`, as a message's sender
/// names it: its main checkout (canonical), and whether `root` is it.
/// `None` outside one.
fn sender_repository(root: &str) -> (Option<String>, bool) {
    let Some(own) = impulse_git::branches::repo_root(root) else {
        return (None, false);
    };
    let own = own.trim_end_matches('/');
    let main = task_registry::canonical(&crate::tasks::main_checkout_root(own));
    let in_main = task_registry::canonical(own) == main;
    (Some(main), in_main)
}

/// The workspace `target` names, from the repository of `cwd`: a task by
/// its folder or branch, the main checkout by its folder's name or
/// `--main`. A name both could be is refused.
pub(crate) fn resolve(cwd: &str, target: &Target) -> Result<Resolved, String> {
    let caller_root = impulse_git::branches::repo_root(cwd)
        .map(|r| r.trim_end_matches('/').to_string())
        .ok_or_else(|| format!("{cwd} isn't in a git repository."))?;
    let main = crate::tasks::main_checkout_root(&caller_root);
    let repository = name_of(&main);
    let has_settings = crate::tasks::load_project_config(&main).is_some();
    let resolved = |name: String, folder: &str, is_main: bool| Resolved {
        name,
        folder: task_registry::canonical(folder),
        is_main,
        main: main.clone(),
        repository: repository.clone(),
        has_settings,
    };
    let name = match target {
        Target::MainCheckout => return Ok(resolved(repository.clone(), &main, true)),
        Target::Named(name) => name.trim().to_string(),
    };
    let tasks = crate::tasks::registry(&main)
        .map(|r| r.tasks)
        .unwrap_or_default();
    let task = tasks
        .iter()
        .find(|t| name_of(&t.path) == name || t.branch == name);
    match (task, name == repository) {
        (Some(task), true) => Err(format!(
            "{name} names both the main checkout and the task {} (branch {}). Use --main (send_to_task's main) for the main checkout, or the task's branch.",
            name_of(&task.path),
            task.branch
        )),
        (Some(task), false) => Ok(resolved(name_of(&task.path), &task.path, false)),
        (None, true) => Ok(resolved(repository.clone(), &main, true)),
        (None, false) => Err(crate::tasks::ended_note(&main, &name).unwrap_or_else(|| {
            format!(
                "impulse tasks: no task named {name}. Run `impulse tasks` (list_tasks) for the names; --main is the main checkout."
            )
        })),
    }
}

/// `resolve`, where a name may also be an absolute path: a task's folder
/// or a main checkout's, in any repository.
pub(crate) fn resolve_anywhere(cwd: &str, target: &Target) -> Result<Resolved, String> {
    let Target::Named(name) = target else {
        return resolve(cwd, target);
    };
    let path = name.trim();
    if !std::path::Path::new(path).is_absolute() {
        return resolve(cwd, target);
    }
    let root = impulse_git::branches::repo_root(path)
        .map(|r| r.trim_end_matches('/').to_string())
        .ok_or_else(|| {
            crate::tasks::ended_note(cwd, path)
                .unwrap_or_else(|| format!("{path} isn't in a git repository."))
        })?;
    let main = crate::tasks::main_checkout_root(&root);
    if task_registry::canonical(&root) == task_registry::canonical(&main) {
        return resolve(&root, &Target::MainCheckout);
    }
    let task = crate::tasks::registry(&main)
        .map(|r| r.tasks)
        .unwrap_or_default()
        .into_iter()
        .find(|t| task_registry::canonical(&t.path) == task_registry::canonical(&root))
        .ok_or_else(|| {
            format!(
                "{path} is in a checkout that's neither a task nor a repository's main checkout."
            )
        })?;
    resolve(&root, &Target::Named(task.branch))
}

// MARK: Answers

fn task_message(message: &Message, extra: Option<&str>) -> TaskMessage {
    let mut note = match &message.state {
        State::Failed(why) => Some(why.clone()),
        State::Declined => Some("The user declined to send it.".into()),
        state if state.is_pending() => message.waiting_for.clone(),
        _ => None,
    };
    if let Some(extra) = extra {
        note = Some(match note {
            Some(note) => format!("{note}\n{extra}"),
            None => extra.to_string(),
        });
    }
    let (reply, turn_ended) = match &message.state {
        State::Answered(reply) => (
            Some(reply.describe(&message.agent)),
            Some(
                match reply.ended {
                    TurnEnd::Finished => "finished",
                    TurnEnd::Interrupted => "interrupted",
                    TurnEnd::Failed(_) => "failed",
                }
                .to_string(),
            ),
        ),
        _ => (None, None),
    };
    TaskMessage {
        id: message.id.clone(),
        task: message.target_name.clone(),
        is_main_checkout: message.target_is_main,
        agent: message.agent.clone(),
        pane: short(&message.target),
        state: message.state.name().to_string(),
        note,
        reply,
        turn_ended,
    }
}

fn message_answer(message: &Message, extra: Option<&str>, json: bool) -> ControlResponse {
    let value = task_message(message, extra);
    let mut response = ControlResponse::answer(&value, value.text(), json);
    response.ok = !matches!(message.state, State::Declined | State::Failed(_));
    response
}

/// How to read the reply later.
fn later(message: &Message) -> String {
    let target = if message.target_is_main {
        "--main".to_string()
    } else {
        message.target_name.clone()
    };
    format!(
        "Read {}'s reply with `impulse tasks reply {target}` (get_task_reply) once it has answered.",
        message.agent
    )
}

fn circle_note(message: &Message) -> String {
    let target = if message.target_is_main {
        "--main".to_string()
    } else {
        message.target_name.clone()
    };
    format!(
        "{} in {} is waiting for your reply, so waiting for its answer would hang you both. The message is sent; finish your turn so your reply reaches it, then read the answer with `impulse tasks reply {target}` (get_task_reply).",
        message.agent, message.target_name
    )
}

/// Ends a wait-graph edge however its call ends.
struct Edge(Option<u64>);

impl Drop for Edge {
    fn drop(&mut self) {
        if let Some(edge) = self.0 {
            with(|s| s.graph.end(edge));
            bump_activity();
        }
    }
}

/// Answer once message `id` is answered (or fails), after `timeout`
/// seconds, or never when the caller hangs up. With `caller`, the wait is
/// an edge of the wait graph; one that would close a circle answers at once.
fn answer_when_replied(
    id: String,
    caller: Option<String>,
    timeout: Option<f64>,
    json: bool,
    reply: ReplyTo,
    cx: &mut App,
) {
    let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
        return failure(&reply, "That message is gone.");
    };
    if !message.state.is_pending() {
        return send(&reply, message_answer(&message, None, json));
    }
    let edge = match caller {
        Some(caller) => match with(|s| {
            s.graph
                .start(&caller, std::slice::from_ref(&message.target))
        }) {
            Ok(edge) => {
                bump_activity();
                Edge(Some(edge))
            }
            Err(_) => {
                let note = circle_note(&message);
                return send(&reply, message_answer(&message, Some(&note), json));
            }
        },
        None => Edge(None),
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _edge = edge;
        let started = Instant::now();
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            if reply.is_closed() {
                return;
            }
            let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
                return failure(&reply, "That message is gone.");
            };
            if !message.state.is_pending() {
                return send(&reply, message_answer(&message, None, json));
            }
            if let Some(timeout) = timeout {
                if started.elapsed().as_secs_f64() >= timeout {
                    let note = format!(
                        "No reply yet after {} seconds. {}",
                        timeout as i64,
                        later(&message)
                    );
                    return send(&reply, message_answer(&message, Some(&note), json));
                }
            }
        }
    })
    .detach();
}

/// Answer a send that doesn't wait for the reply: once an extension has
/// said it delivered what it was handed (or a moment passes).
fn answer_sent(id: String, extra: Option<String>, json: bool, reply: ReplyTo, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let started = Instant::now();
        loop {
            let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
                return failure(&reply, "That message is gone.");
            };
            if message.state != State::HandedOut || started.elapsed() >= HANDOFF_WAIT {
                let mut notes: Vec<String> = extra.clone().into_iter().collect();
                if message.state.is_pending() {
                    notes.push(later(&message));
                }
                let note = (!notes.is_empty()).then(|| notes.join("\n"));
                return send(&reply, message_answer(&message, note.as_deref(), json));
            }
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
    })
    .detach();
}

// MARK: Delivery

/// Why a queued message can no longer be delivered under the current
/// `agent_task_messages` setting and repository trust.
fn revoke_reason(
    setting: MessageSetting,
    trusted_main: Option<&str>,
    is_trusted: impl FnOnce(&str) -> bool,
) -> Option<&'static str> {
    if setting == MessageSetting::Off {
        return Some(
            "Sending messages to other agents was turned off in Impulse's settings (agent_task_messages) before it was delivered.",
        );
    }
    if setting == MessageSetting::Always {
        return None;
    }
    trusted_main
        .filter(|main| setting != MessageSetting::TrustedProjects || !is_trusted(main))
        .map(|_| "The repository it went to stopped being trusted before it was delivered.")
}

/// Fail the messages waiting for `pane` that what let them through no
/// longer allows: messages turned off (`agent_task_messages` = off) since
/// they were sent, or, for those sent only because the repository was
/// trusted, that trust or that setting taken back. Run before anything is
/// delivered.
pub(crate) fn drop_revoked(pane: &str, cx: &App) {
    let setting = MessageSetting::from_setting(&SettingsStore::get(cx).agent_task_messages);
    with(|s| {
        let waiting: Vec<String> = s
            .mailbox
            .queued_for(pane)
            .into_iter()
            // Impulse's own notes aren't another agent's messages.
            .filter(|m| m.note_about.is_none())
            .map(|m| m.id.clone())
            .collect();
        for id in waiting {
            let why = revoke_reason(
                setting,
                s.by_trust.get(&id).map(String::as_str),
                crate::workbench_trust::is_trusted,
            );
            if let Some(why) = why {
                s.mailbox.fail(&id, why);
                bump_activity();
            }
        }
        let Store {
            by_trust, mailbox, ..
        } = s;
        by_trust.retain(|id, _| mailbox.get(id).is_some_and(|m| m.state.is_pending()));
    });
}

/// The pane's terminal, remembered for delivering to it later.
pub(crate) fn remember(pane: &str, terminal: &Entity<TerminalView>) {
    with(|s| s.terminals.insert(pane.to_string(), terminal.downgrade()));
}

/// Get `pane`'s next message to its agent, if it can take one now; else
/// note what it waits for.
pub(crate) fn pump(pane: &str, cx: &mut App) {
    drop_revoked(pane, cx);
    let Some(message) = with(|s| s.mailbox.next_for(pane).cloned()) else {
        if with(|s| s.held.remove(pane)) {
            bump_activity();
            notify_terminal(pane, cx);
        }
        return;
    };
    let Some(terminal) = with(|s| s.terminals.get(pane).and_then(|w| w.upgrade())) else {
        agent_gone(pane, &format!("{}'s terminal closed.", message.agent));
        return;
    };
    let (agent_id, state, reports_by_hook, draft, ready_reported) = {
        let view = terminal.read(cx);
        let tracker = &view.agent;
        (
            tracker.agent.as_ref().map(|a| a.id.clone()),
            tracker.state(),
            tracker.reports_by_hook,
            tracker.draft,
            tracker.ready_reported(),
        )
    };
    let (Some(agent_id), Some(state)) = (agent_id, state) else {
        agent_gone(pane, &format!("{} quit before taking it.", message.agent));
        return;
    };
    if state == AgentState::Exited {
        agent_gone(pane, &format!("{} quit before taking it.", message.agent));
        return;
    }
    let agent = message.agent.clone();
    // An extension waiting for messages.
    if let Some(inbox) = with(|s| s.inbox.remove(pane)) {
        if !inbox.reply.is_closed() {
            if let Some(handed) = with(|s| s.mailbox.hand_out(pane)) {
                bump_activity();
                let line = hook_reply::inbox_message(
                    &handed.id,
                    &handed.text,
                    handed.mode.as_str(),
                    &handed.sender_label,
                );
                send(&inbox.reply, ControlResponse::ok_message(line));
            }
            return;
        }
    }
    if let Some(left) = with(|s| {
        s.inbox_seen
            .get(pane)
            .and_then(|seen| INBOX_GRACE.checked_sub(seen.elapsed()))
    }) {
        // If the extension doesn't come back, the message goes another way.
        let again = pane.to_string();
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor().timer(left).await;
            cx.update(|cx| pump(&again, cx));
        })
        .detach();
        return waiting(
            &message.id,
            format!("Impulse's extension in {agent}'s terminal takes it next."),
        );
    }
    let busy = matches!(state, AgentState::Working | AgentState::NeedsInput);
    let by_stop_hook = match agent_id.as_str() {
        "claude" | "agy" => reports_by_hook,
        "codex" => with(|s| s.stop_hooks.contains(pane)),
        _ => false,
    };
    if busy && by_stop_hook {
        return waiting(
            &message.id,
            format!("{agent} is working; it gets the message when its current turn ends."),
        );
    }
    let activity = if busy {
        if state == AgentState::Working {
            AgentActivity::Working
        } else {
            AgentActivity::NeedsInput
        }
    } else {
        AgentActivity::Idle
    };
    match typing(activity, &draft) {
        Typing::Now => {
            if let Some(typed) = with(|s| s.typed.get(pane).copied()) {
                if typed.elapsed() < TYPING_GAP {
                    let pane = pane.to_string();
                    cx.spawn(async move |cx: &mut AsyncApp| {
                        cx.background_executor().timer(TYPING_GAP).await;
                        cx.update(|cx| pump(&pane, cx));
                    })
                    .detach();
                    return;
                }
            }
            // Everything waiting goes in as one prompt.
            let queued: Vec<Message> =
                with(|s| s.mailbox.queued_for(pane).into_iter().cloned().collect());
            let text = queued
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            with(|s| {
                for message in &queued {
                    s.mailbox.delivered(&message.id);
                }
                s.typed.insert(pane.to_string(), Instant::now());
                s.held.remove(pane);
            });
            bump_activity();
            // Sent with Return only at a prompt the agent reported: at one
            // that's only guessed (silence, a stopped spinner) an approval
            // may be open, and the Return would answer it. Then it waits
            // in the prompt for the user to send.
            terminal.update(cx, |view, cx| {
                view.paste_into_program(&text, ready_reported, cx);
                cx.notify();
            });
        }
        Typing::AfterTurn => {
            waiting(
                &message.id,
                if state == AgentState::NeedsInput {
                    format!("{agent} is waiting for the user; the message is typed into its prompt once its turn ends.")
                } else {
                    format!("{agent} is working; the message is typed into its prompt when its turn ends.")
                },
            )
        }
        Typing::AfterDraft => {
            waiting(
                &message.id,
                format!(
                    "The user has typed into {agent}'s prompt without sending it, so the message waits until they send or clear it (or insert it from the agent's toolbelt)."
                ),
            );
            if with(|s| s.held.insert(pane.to_string())) {
                bump_activity();
                notify_terminal(pane, cx);
            }
        }
        Typing::Never => agent_gone(pane, &format!("{agent} quit before taking it.")),
    }
}

/// The next message's question in the window `me`, once the one up has
/// closed: the first whose sender still waits for it.
fn ask_next(me: EntityId, workbench: WeakEntity<Workbench>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        // One the user has allowed since goes without a question: then the
        // next is decided too.
        while !with(|s| s.asking.contains(&me)) {
            let next = with(|s| {
                let queue = s.queued.get_mut(&me)?;
                let next = std::iter::from_fn(|| queue.pop_front()).find(|q| !q.reply.is_closed());
                if queue.is_empty() {
                    s.queued.remove(&me);
                }
                next
            });
            let Some(next) = next else { return };
            if workbench
                .update(cx, |workbench, cx| (next.decide)(workbench, window, cx))
                .is_err()
            {
                return;
            }
        }
    });
}

/// A turn of `pane`'s agent ended: the messages delivered to it before
/// now are answered with `reply`, and saved in their repository so the
/// reply outlives this run.
fn answer(s: &mut Store, pane: &str, reply: &Reply) {
    let now = SystemTime::now();
    let answered = s.mailbox.turn_ended(pane, reply);
    if !answered.is_empty() {
        bump_activity();
    }
    let saved: Vec<SavedReply> = answered
        .iter()
        .filter_map(|id| s.mailbox.get(id))
        .filter_map(|message| SavedReply::from_message(message, now))
        .collect();
    if !saved.is_empty() {
        std::thread::spawn(move || save_replies(saved));
    }
}

/// Write replies to their repositories' files, one save at a time.
fn save_replies(saved: Vec<SavedReply>) {
    static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _saving = SAVING.lock();
    for reply in saved {
        let Some(common) = impulse_git::branches::common_git_directory(&reply.target_folder) else {
            continue;
        };
        if let Err(error) = task_messages::save_reply(&common, reply) {
            log::warn!("Couldn't save a task's reply: {error}");
        }
    }
}

fn waiting(id: &str, why: String) {
    with(|s| s.mailbox.waiting(id, why));
}

fn notify_terminal(pane: &str, cx: &mut App) {
    if let Some(terminal) = with(|s| s.terminals.get(pane).and_then(|w| w.upgrade())) {
        terminal.update(cx, |_, cx| cx.notify());
    }
}

/// The agent in `pane` is another one now (a new session): what the user
/// allowed its messages doesn't carry over.
pub(crate) fn sender_changed(pane: &str) {
    with(|s| s.allowances.forget(pane));
}

/// The agent in `pane` quit, or its terminal closed. Nothing the user
/// allowed its messages lasts: whatever runs there next asks again.
pub(crate) fn agent_gone(pane: &str, why: &str) {
    with(|s| {
        s.allowances.forget(pane);
        s.mailbox.agent_gone(pane, why);
        s.inbox.remove(pane);
        s.inbox_seen.remove(pane);
        s.stop_blocks.remove(pane);
        s.stop_hooks.remove(pane);
        s.continued.remove(pane);
        s.prompted.remove(pane);
        s.held.remove(pane);
    });
    bump_activity();
}

/// The sender of the message held in `pane` for the user's draft, for the
/// toolbelt.
pub(crate) fn held_for_draft(pane: &str) -> Option<String> {
    with(|s| {
        if !s.held.contains(pane) {
            return None;
        }
        s.mailbox.next_for(pane).map(|m| m.sender_label.clone())
    })
}

/// The toolbelt's Insert: type the held messages into the prompt after the
/// user's draft, without pressing Return; the user sends them.
pub(crate) fn insert_held(pane: &str, terminal: &mut TerminalView, cx: &mut Context<TerminalView>) {
    let queued: Vec<Message> = with(|s| s.mailbox.queued_for(pane).into_iter().cloned().collect());
    if queued.is_empty() {
        return;
    }
    let text = queued
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    with(|s| {
        for message in &queued {
            s.mailbox.delivered(&message.id);
        }
        s.held.remove(pane);
    });
    terminal.paste_into_program(&format!("\n\n{text}"), false, cx);
    cx.notify();
}

/// A terminal's agent changed state: an agent without hooks answers at its
/// turn's end, and whatever waits may go in now.
pub(crate) fn state_changed(
    pane: &str,
    before: AgentState,
    turn_ended: bool,
    reports_by_hook: bool,
    cx: &mut App,
) {
    with(|s| {
        if turn_ended && !reports_by_hook && before == AgentState::Working {
            answer(
                s,
                pane,
                &Reply {
                    text: None,
                    ended: TurnEnd::Finished,
                },
            );
        }
    });
    let anything = with(|s| s.mailbox.next_for(pane).is_some());
    if anything {
        pump(pane, cx);
    }
}

/// The user sent what they'd typed into the agent's prompt (Return pressed
/// in its terminal): a turn the user started, so what the agent's own
/// messages count starts over. Only a keystroke does that: a state change
/// the agent reports itself (`impulse status`, set_status) mustn't reset
/// its own cap.
pub(crate) fn draft_sent(pane: &str, cx: &mut App) {
    with(|s| s.allowances.turn_started(pane, false));
    if with(|s| s.held.contains(pane)) {
        pump(pane, cx);
    }
}

// MARK: Hooks

/// What a hook says about the turn's end, as the reply to the messages
/// delivered before it.
fn turn_reply(hook: &AgentHook, event: &str, message: Option<&str>) -> Option<Reply> {
    // Cleaned as messages are: the reply is printed in the sender's
    // terminal, where an escape sequence would act.
    let text = message.map(cleaned).filter(|m| !m.trim().is_empty());
    Some(match hook {
        AgentHook::Stopped if matches!(event, "Interrupted" | "session.execution.interrupted") => {
            Reply {
                text: None,
                ended: TurnEnd::Interrupted,
            }
        }
        AgentHook::Stopped => Reply {
            text,
            ended: TurnEnd::Finished,
        },
        AgentHook::Interrupted => Reply {
            text: None,
            ended: TurnEnd::Interrupted,
        },
        // The error comes from the agent's hook as its text does.
        AgentHook::Failed(error) => Reply {
            text: None,
            ended: TurnEnd::Failed(cleaned(error)),
        },
        _ => return None,
    })
}

/// A hook event from `pane`'s agent, once it's known what it means
/// (`hook`): a turn's end answers the messages delivered before it, and a
/// Stop that Impulse's Stop hook can answer delivers what waits, keeping
/// the agent going (`Some(reason)`, for `hook_reply::block`; the caller
/// keeps the agent Working).
pub(crate) fn hook_event(
    pane: &str,
    agent: Option<&str>,
    event: &str,
    hook: Option<&AgentHook>,
    message: Option<&str>,
) -> Option<String> {
    with(|s| {
        if agent == Some("codex") && event == "Stop" {
            s.stop_hooks.insert(pane.to_string());
        }
        match event {
            "PostToolUse" => {
                s.stop_blocks.remove(pane);
            }
            // Antigravity's turn starts at its first call to the model.
            // It reports a Stop for Esc too, so a second one needs no
            // reading; and the call that carries on after its Stop hook
            // delivered messages is that same run of blocks.
            "PreInvocation" if agent == Some("agy") => {
                if hook == Some(&AgentHook::PromptSubmitted) && !s.continued.remove(pane) {
                    s.stop_blocks.remove(pane);
                }
            }
            "UserPromptSubmit" => {
                s.stop_blocks.remove(pane);
                // A second prompt while a message is still unanswered: the
                // turn that had it was stopped (Claude Code reports no Stop
                // when the user presses Esc).
                if s.mailbox.answering(pane) && !s.prompted.insert(pane.to_string()) {
                    answer(
                        s,
                        pane,
                        &Reply {
                            text: None,
                            ended: TurnEnd::Interrupted,
                        },
                    );
                    s.prompted.remove(pane);
                }
            }
            _ => {}
        }
        // Codex's notify program reports the turn's end too; with its Stop
        // hook installed, the hook (which comes first) speaks for it.
        let from_notify =
            agent == Some("codex") && event == "agent-turn-complete" && s.stop_hooks.contains(pane);
        if let Some(reply) = hook.and_then(|hook| turn_reply(hook, event, message)) {
            if !from_notify {
                answer(s, pane, &reply);
                s.prompted.remove(pane);
            }
        }
        let stop_hook = matches!(agent, Some("claude" | "codex" | "agy")) && event == "Stop";
        if agent == Some("agy") && event == "Stop" {
            s.continued.remove(pane);
        }
        if !stop_hook || hook != Some(&AgentHook::Stopped) {
            return None;
        }
        let queued: Vec<Message> = s.mailbox.queued_for(pane).into_iter().cloned().collect();
        let blocks = s.stop_blocks.get(pane).copied().unwrap_or(0);
        if queued.is_empty() || blocks >= STOP_BLOCKS {
            return None;
        }
        s.stop_blocks.insert(pane.to_string(), blocks + 1);
        if agent == Some("agy") {
            s.continued.insert(pane.to_string());
        }
        // As a prompt would: stopped with Esc, no Stop comes, and the
        // next prompt says so. Impulse's notes have no answer to miss.
        if queued.iter().any(|m| m.note_about.is_none()) {
            s.prompted.insert(pane.to_string());
        }
        for message in &queued {
            s.mailbox.delivered(&message.id);
        }
        bump_activity();
        Some(
            queued
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n---\n\n"),
        )
    })
}

/// `impulse hook <agent> inbox [--ack <id>]`: the extension delivered
/// `ack`; anything else it was handed and didn't acknowledge goes back in
/// the queue; then it waits for the next message.
pub(crate) fn inbox(
    terminal: Option<&Entity<TerminalView>>,
    from_shell: bool,
    ack: Option<String>,
    reply: ReplyTo,
    cx: &mut App,
) {
    let Some(terminal) = terminal else {
        return send(&reply, ControlResponse::ok());
    };
    if !from_shell {
        return failure(
            &reply,
            "The inbox only answers the terminal's own processes.",
        );
    }
    let pane = terminal.read(cx).agent.id.clone();
    remember(&pane, terminal);
    let serial = with(|s| {
        if let Some(id) = &ack {
            if s.mailbox.acknowledge(&pane, id) {
                bump_activity();
            }
        }
        if s.mailbox.take_back(&pane) > 0 {
            bump_activity();
        }
        s.inbox_seen.insert(pane.clone(), Instant::now());
        s.inbox_serial += 1;
        let serial = s.inbox_serial;
        if let Some(old) = s.inbox.insert(pane.clone(), Inbox { serial, reply }) {
            send(&old.reply, ControlResponse::ok());
        }
        serial
    });
    pump(&pane, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(INBOX_POLL).await;
        with(|s| {
            if s.inbox.get(&pane).is_some_and(|i| i.serial == serial) {
                if let Some(inbox) = s.inbox.remove(&pane) {
                    send(&inbox.reply, ControlResponse::ok());
                }
            }
        });
    })
    .detach();
}

// MARK: Telling agents a task is archived

/// Have the agent in `terminal` told when the task at `folder` is archived.
/// False when no agent runs there.
pub(crate) fn follow_task(folder: &str, terminal: &Entity<TerminalView>, cx: &App) -> bool {
    let tracker = &terminal.read(cx).agent;
    if tracker.agent.is_none() {
        return false;
    }
    let pane = tracker.id.clone();
    remember(&pane, terminal);
    let folder = task_registry::canonical(folder);
    with(|s| {
        let panes = s.followers.entry(folder).or_default();
        if !panes.contains(&pane) {
            panes.push(pane);
        }
    });
    true
}

/// A pane's own request to archive a task, under way: its answer tells the
/// pane, so it gets no note. One that ends unanswered (declined, or the
/// agent gave up waiting) changes nothing.
pub(crate) struct Answering {
    folder: String,
    answered: Cell<bool>,
}

impl Answering {
    pub fn start(folder: String, pane: Option<String>) -> Self {
        if let Some(pane) = pane {
            with(|s| s.answering_archive.insert(folder.clone(), pane));
        }
        Answering {
            folder,
            answered: Cell::new(false),
        }
    }

    /// The caller is told; `tell_task_ended` may still be to come.
    pub fn answered(&self) {
        self.answered.set(true);
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        if !self.answered.get() {
            with(|s| s.answering_archive.remove(&self.folder));
        }
    }
}

/// `pane`'s agent, by its display name, if one runs there.
fn running_agent(pane: &str, cx: &App) -> Option<String> {
    let terminal = with(|s| s.terminals.get(pane).and_then(|w| w.upgrade()))?;
    let tracker = &terminal.read(cx).agent;
    let agent = tracker.agent.as_ref()?;
    (tracker.state()? != AgentState::Exited).then(|| agent.display_name.clone())
}

fn send_note(pane: &str, agent: &str, folder: &str, text: &str, cx: &mut App) {
    with(|s| {
        s.mailbox.add_note(
            pane,
            agent,
            folder,
            &name_of(folder),
            &cleaned(text),
            SystemTime::now(),
        )
    });
    bump_activity();
    pump(pane, cx);
}

/// An archived task is back (Undo, Restore Task): the agents told it was
/// archived are told that too, or never hear of either, and are told again
/// when it's next archived.
pub(crate) fn tell_task_restored(folder: &str, cx: &mut App) {
    let folder = task_registry::canonical(folder);
    let told = with(|s| {
        let told = s.told_archived.remove(&folder).unwrap_or_default();
        s.followers.insert(folder.clone(), told.clone());
        told
    });
    for pane in told {
        let Some(agent) = running_agent(&pane, cx) else {
            continue;
        };
        if with(|s| s.mailbox.withdraw_notes(&pane, &folder)) {
            continue;
        }
        let text = format!(
            "The user brought the task {} back after it was archived: its folder {folder} and its branch are there again, and what was merged stays merged. No answer is needed.",
            name_of(&folder)
        );
        send_note(&pane, &agent, &folder, &text, cx);
    }
}

impl Workbench {
    /// A task is archived: tell the agents that started it or asked to
    /// finish it. After a restart, which forgets their terminals, that's
    /// the agent in the workspace the task was asked for from, if only one
    /// runs there.
    pub(crate) fn tell_task_ended(
        &mut self,
        task: &crate::task_cleanup::ArchivedTask,
        cx: &mut Context<Self>,
    ) {
        let Some(ended) = &task.ended else { return };
        let folder = ended.path.clone();
        let (followers, answered) = with(|s| {
            (
                // Not for another task made at the same path later.
                s.followers.remove(&folder).unwrap_or_default(),
                s.answering_archive.remove(&folder),
            )
        });
        let mut told: Vec<(String, String)> = followers
            .into_iter()
            .filter_map(|pane| running_agent(&pane, cx).map(|agent| (pane, agent)))
            .collect();
        if told.is_empty() {
            let from = task.record.as_ref().and_then(|r| r.requested_from.as_ref());
            if let Some(from) = from {
                let agents = agents_at(from, Some((cx.entity_id(), self)), cx);
                if let [only] = agents.as_slice() {
                    remember(&only.pane, &only.terminal);
                    told.push((only.pane.clone(), only.agent.clone()));
                }
            }
        }
        with(|s| {
            let panes = told.iter().map(|(pane, _)| pane.clone()).collect();
            s.told_archived.insert(folder.clone(), panes);
        });
        let text = format!(
            "The task {} of {}, which you started or asked to finish, is done with. {} No answer is needed: go on with anything that waited for it.",
            ended.name(),
            name_of(&task.main_root),
            ended.describe()
        );
        for (pane, agent) in told {
            if answered.as_ref() != Some(&pane) {
                send_note(&pane, &agent, &folder, &text, cx);
            }
        }
    }
}

// MARK: Waiting on a workspace

/// `tasks wait`'s check: whether `folder` has an agent at work, or a
/// message on its way or unanswered.
pub(crate) fn folder_busy(folder: &str, cx: &App) -> bool {
    let folder = task_registry::canonical(folder);
    with(|s| s.mailbox.pending_for_folder(&folder))
        || agents_at(&folder, None, cx)
            .iter()
            .any(|a| matches!(a.state, AgentState::Working | AgentState::NeedsInput))
}

/// `tasks wait` from `caller` on the agents in `folder`: an edge of the
/// wait graph while it waits, or the circle it would close.
pub(crate) fn start_waiting(caller: &str, folder: &str, cx: &App) -> Result<Option<u64>, String> {
    let targets: Vec<String> = agents_at(folder, None, cx)
        .into_iter()
        .map(|a| a.pane)
        .filter(|p| p != caller)
        .collect();
    if targets.is_empty() {
        return Ok(None);
    }
    with(|s| s.graph.start(caller, &targets))
        .map(Some)
        .map_err(|_| {
            "its agent is waiting for your reply, so waiting for it would hang you both. Finish your turn so your reply reaches it; wait again afterwards.".to_string()
        })
}

pub(crate) fn stop_waiting(edge: Option<u64>) {
    drop(Edge(edge));
}

// MARK: Sending

/// What a message's sender is, as the request found it.
#[derive(Clone)]
struct Sender {
    pane: String,
    terminal: Entity<TerminalView>,
    agent: String,
    workspace: Option<String>,
    /// Its workspace's folder.
    root: Option<String>,
    /// That folder's repository, by its main checkout (canonical, looked
    /// up off the main thread), and whether it's the main checkout.
    repository: Option<String>,
    in_main: bool,
}

impl Workbench {
    /// The workspace `terminal` is in.
    fn workspace_of_terminal(
        &self,
        terminal: &Entity<TerminalView>,
    ) -> Option<&crate::workspace::Workspace> {
        let id = terminal.entity_id();
        self.workspaces.iter().find(|w| {
            w.all_surfaces()
                .filter_map(Surface::terminal)
                .any(|t| t.entity_id() == id)
        })
    }

    /// `impulse tasks send` (send_to_task).
    pub(crate) fn send_task_message(
        &mut self,
        request: &ControlRequest,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        let Command::Tasks(Tasks::Send(send)) = request.parsed() else {
            return failure(&reply, "usage: impulse tasks send <task>|--main <message>");
        };
        let json = request.wants_json();
        let body = cleaned(&send.message);
        if body.trim().is_empty() {
            return failure(&reply, "The message is empty.");
        }
        if body.len() > BRIEF_LIMIT {
            return failure(&reply, "The message holds more than 16 KB.");
        }
        let sender = {
            let tracker = &terminal.read(cx).agent;
            let workspace = self.workspace_of_terminal(&terminal);
            Sender {
                pane: tracker.id.clone(),
                terminal: terminal.clone(),
                agent: tracker
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    // A command run in a terminal without an agent.
                    .unwrap_or_else(|| "the terminal".into()),
                workspace: workspace.map(|w| w.name()),
                root: workspace.map(|w| w.root.to_string_lossy().into_owned()),
                repository: None,
                in_main: false,
            }
        };
        let Some(sender_root) = sender.root.clone() else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        remember(&sender.pane, &terminal);
        let target = send.task.clone();
        // Any repository's agents: the user is asked about each workspace
        // it sends to, as for its own repository's.
        let work = cx.background_spawn(async move {
            let resolved = resolve_anywhere(&cwd, &target)?;
            Ok::<_, String>((resolved, sender_repository(&sender_root)))
        });
        cx.spawn_in(window, async move |workbench, cx| {
            let resolved = work.await;
            let answered = workbench.update_in(cx, |workbench, window, cx| match resolved {
                Ok((resolved, (repository, in_main))) => workbench.send_resolved(
                    Sender {
                        repository,
                        in_main,
                        ..sender
                    },
                    resolved,
                    body,
                    send.now,
                    send.pane,
                    send.wait,
                    json,
                    reply.clone(),
                    window,
                    cx,
                ),
                Err(message) => failure(&reply, message),
            });
            if answered.is_err() {
                failure(&reply, "The window closed.");
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn send_resolved(
        &mut self,
        sender: Sender,
        resolved: Resolved,
        body: String,
        now: bool,
        pane: Option<String>,
        wait: Option<Option<f64>>,
        json: bool,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Decided again from the start if it has to wait for another
        // message's question.
        let again = (
            sender.clone(),
            resolved.clone(),
            body.clone(),
            pane.clone(),
            reply.clone(),
        );
        let agents = agents_at(&resolved.folder, Some((cx.entity_id(), self)), cx);
        let name = resolved.name.clone();
        let own = agents.iter().any(|a| a.pane == sender.pane);
        let others: Vec<&AgentTerminal> = agents.iter().filter(|a| a.pane != sender.pane).collect();
        let listed = || {
            others
                .iter()
                .map(|a| {
                    format!(
                        "{} in terminal {} ({})",
                        a.agent,
                        short(&a.pane),
                        describe_state(a.state)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let chosen = match (pane.as_deref().map(str::to_lowercase), others.len()) {
            (Some(pane), _) if sender.pane.to_lowercase().starts_with(&pane) && pane.len() >= 4 => {
                Err("That's your own terminal: send to another agent.".to_string())
            }
            (Some(pane), _) => {
                let found: Vec<&&AgentTerminal> = others
                    .iter()
                    .filter(|a| pane.len() >= 4 && a.pane.to_lowercase().starts_with(&pane))
                    .collect();
                match found.as_slice() {
                    [one] => Ok((**one).clone()),
                    _ if others.is_empty() => Err(format!("{name}: no agent is running.")),
                    _ => Err(format!(
                        "{name}: no agent in terminal {pane}. Its agents: {}.",
                        listed()
                    )),
                }
            }
            (None, 0) if own => Err(format!(
                "{name} is your own workspace, and no other agent runs there."
            )),
            (None, 0) => Err(format!("{name}: no agent is running.")),
            (None, 1) => Ok(others[0].clone()),
            (None, count) => Err(format!(
                "{name} runs {count} agents: {}. Say which with --pane <id> (send_to_task's pane).",
                listed()
            )),
        };
        let target = match chosen {
            Ok(target) => target,
            Err(message) => return failure(&reply, message),
        };
        remember(&target.pane, &target.terminal);
        // Only Pi (and Oh My Pi) and opencode take a message mid-turn.
        let steers = matches!(target.agent_id.as_str(), "pi" | "omp" | "opencode");
        let extra = (now && !steers).then(|| {
            format!(
                "{} takes messages only once it has finished what it's doing, so --now (now) made no difference.",
                target.agent
            )
        });
        let mode = if now && steers {
            Mode::Steer
        } else {
            Mode::FollowUp
        };
        let workspace = sender
            .workspace
            .clone()
            .or_else(|| sender.root.as_deref().map(name_of))
            .unwrap_or_default();
        let new = NewMessage {
            sender: sender.pane.clone(),
            sender_label: task_messages::sender_label(
                &sender.agent,
                &workspace,
                sender.repository.as_deref().map(name_of).as_deref(),
                sender.in_main,
            ),
            sender_root: sender
                .root
                .as_deref()
                .map(task_registry::canonical)
                .unwrap_or_default(),
            target: target.pane.clone(),
            target_folder: resolved.folder.clone(),
            target_name: name.clone(),
            target_is_main: resolved.is_main,
            agent: target.agent.clone(),
            body,
            mode,
        };
        let settings = SettingsStore::get(cx).clone();
        let project_trusted = !resolved.has_settings
            || crate::tasks::already_trusted_project_config(&resolved.main).is_some();
        let (allowed, sent) = with(|s| {
            (
                s.allowances.is_allowed(&sender.pane, &resolved.folder),
                s.allowances.sent(&sender.pane, &resolved.folder),
            )
        });
        let setting = MessageSetting::from_setting(&settings.agent_task_messages);
        let repository_trusted = self.trust.is_trusted(&resolved.main);
        let decision = task_requests::decide_message(
            setting,
            MessageRequest {
                repository_trusted,
                project_trusted,
                allowed_until_quit: allowed,
                sent_this_turn: sent,
                from_other_repository: sender.repository.as_deref()
                    != Some(task_registry::canonical(&resolved.main).as_str()),
            },
        );
        // Let through by trust alone, not by the user: checked again before
        // it goes (`drop_revoked`).
        let by_trust = !allowed && setting == MessageSetting::TrustedProjects && repository_trusted;
        let main = resolved.main.clone();
        let sender_pane = sender.pane.clone();
        let folder = resolved.folder.clone();
        let reply_for_deliver = reply.clone();
        let deliver = move |id: String, cx: &mut App| {
            let reply = reply_for_deliver;
            with(|s| s.allowances.count(&sender_pane, &folder));
            pump(&target.pane, cx);
            match wait {
                Some(timeout) => {
                    answer_when_replied(id, Some(sender_pane.clone()), timeout, json, reply, cx)
                }
                None => answer_sent(id, extra, json, reply, cx),
            }
        };
        match decision {
            MessageDecision::Refuse(why) => failure(&reply, why),
            MessageDecision::Send => {
                let id = with(|s| {
                    let id = s.mailbox.add(new, true, SystemTime::now());
                    if by_trust {
                        s.by_trust.insert(id.clone(), main);
                    }
                    id
                });
                bump_activity();
                deliver(id, cx);
            }
            MessageDecision::Ask => {
                let at_cap = sent >= task_messages::MESSAGES_PER_TURN;
                if crate::agent_requests::uses_inbox_prompts(cx) {
                    let preview = compact_preview(&new.body, 120);
                    let requester = new.sender_label.clone();
                    let target_name = new.target_name.clone();
                    let sender_pane_id = new.sender.clone();
                    let target_folder = new.target_folder.clone();
                    let id = with(|s| s.mailbox.add(new, false, SystemTime::now()));
                    bump_activity();
                    if !crate::agent_notify::app_in_front(cx) {
                        window.request_attention();
                    }
                    type DeliverFn = Box<dyn FnOnce(String, &mut App)>;
                    let deliver_cell: Rc<RefCell<Option<DeliverFn>>> =
                        Rc::new(RefCell::new(Some(Box::new(deliver))));
                    let cancel_reply = reply.clone();
                    let disconnect_id = id.clone();
                    let review_action: crate::agent_requests::RequestAction = {
                        let (id, sender, deliver_cell, reply) = (
                            id.clone(),
                            sender.clone(),
                            deliver_cell.clone(),
                            reply.clone(),
                        );
                        Box::new(move |workbench, window, cx| {
                            if let Some(deliver) = deliver_cell.borrow_mut().take() {
                                workbench.ask_about_message_dialog(
                                    id, sender, at_cap, false, deliver, reply, window, cx,
                                );
                            }
                        })
                    };
                    let sender_pane_key = sender_pane_id.clone();
                    let target_folder_key = target_folder.clone();
                    let approve_action: crate::agent_requests::RequestAction = {
                        let (id, deliver_cell, sender_pane_id, target_folder) = (
                            id.clone(),
                            deliver_cell.clone(),
                            sender_pane_id,
                            target_folder,
                        );
                        Box::new(move |_, _, cx| {
                            with(|s| {
                                s.mailbox.decide(&id, true);
                                if at_cap {
                                    s.allowances.reset(&sender_pane_id, &target_folder);
                                }
                            });
                            bump_activity();
                            if let Some(deliver) = deliver_cell.borrow_mut().take() {
                                deliver(id, cx);
                            }
                        })
                    };
                    let decline_action: crate::agent_requests::RequestAction = {
                        let (id, reply) = (id.clone(), reply.clone());
                        Box::new(move |_, _, _| {
                            with(|s| s.mailbox.decide(&id, false));
                            bump_activity();
                            if let Some(message) = with(|s| s.mailbox.get(&id).cloned()) {
                                send(&reply, message_answer(&message, None, json));
                            }
                        })
                    };
                    let close_id = id.clone();
                    let close_reply = reply.clone();
                    let pending = crate::agent_requests::PendingRequest::new(
                        crate::agent_requests::RequestKind::SendMessage,
                        format!("Message · {} → {target_name}", sender.agent),
                        requester,
                        Some(resolved.main.clone()),
                        (!preview.is_empty()).then_some(preview),
                        "Review…",
                        Some("Send"),
                        "Decline",
                        move || cancel_reply.is_closed(),
                        review_action,
                        Some(approve_action),
                        decline_action,
                        move || {
                            with(|s| s.mailbox.decide(&close_id, false));
                            bump_activity();
                            failure(&close_reply, "The window closed.");
                        },
                    )
                    .with_message_key(sender_pane_key, target_folder_key)
                    .with_on_disconnect(move || {
                        with(|s| s.mailbox.decide(&disconnect_id, false));
                        bump_activity();
                    });
                    self.enqueue_agent_request(pending, window, cx);
                    return;
                }
                let me = cx.entity_id();
                if !with(|s| s.asking.insert(me)) {
                    // One question at a time: this one comes once the user
                    // has answered those before it, and its sender waits.
                    let (sender, resolved, body, pane, reply) = again;
                    let queued = Queued {
                        reply: reply.clone(),
                        decide: Box::new(move |workbench, window, cx| {
                            workbench.send_resolved(
                                sender, resolved, body, now, pane, wait, json, reply, window, cx,
                            )
                        }),
                    };
                    with(|s| s.queued.entry(me).or_default().push_back(queued));
                    return;
                }
                let id = with(|s| s.mailbox.add(new, false, SystemTime::now()));
                bump_activity();
                self.ask_about_message_dialog(id, sender, at_cap, true, deliver, reply, window, cx);
            }
        }
    }

    /// The question before a message goes: who sends it, to whom, the
    /// message, and whether to allow that pane's further messages there
    /// until Impulse quits. `from_modal_queue` is true in `"modal"` mode
    /// where `s.asking` serializes one alert at a time.
    #[allow(clippy::too_many_arguments)]
    fn ask_about_message_dialog(
        &mut self,
        id: String,
        sender: Sender,
        at_cap: bool,
        from_modal_queue: bool,
        deliver: impl FnOnce(String, &mut App) + 'static,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
            return;
        };
        let me = cx.entity_id();
        let workbench = cx.entity().downgrade();
        let target = if message.target_is_main {
            format!("{} (the main checkout)", message.target_name)
        } else {
            format!("the task {}", message.target_name)
        };
        let title = format!(
            "Send {}'s message to {} in {target}?",
            sender.agent, message.agent
        );
        let mut about = format!(
            "From {}. {} reads it as another agent's message, acts on it, and its reply goes back.",
            message.sender_label, message.agent
        );
        if at_cap {
            about += &format!(
                " It has sent {} messages there since its last turn you started.",
                task_messages::MESSAGES_PER_TURN
            );
        }
        let allow_label: gpui_kit::SharedString = format!(
            "Allow further messages from {} in {} to {} until Impulse quits",
            sender.agent,
            sender.workspace.clone().unwrap_or_default(),
            message.target_name
        )
        .into();
        let allow = Rc::new(Cell::new(false));
        let deliver = Rc::new(RefCell::new(Some(deliver)));
        let reply_for_no = reply.clone();
        let decided = Rc::new(Cell::new(false));
        let send_it: crate::tasks::Run = {
            let (id, allow, deliver, decided) =
                (id.clone(), allow.clone(), deliver.clone(), decided.clone());
            let (sender_pane, folder) = (message.sender.clone(), message.target_folder.clone());
            let workbench = workbench.clone();
            Rc::new(move |window, cx| {
                window.close_dialog(cx);
                if decided.replace(true) {
                    return;
                }
                if from_modal_queue {
                    ask_next(me, workbench.clone(), window, cx);
                }
                with(|s| {
                    if from_modal_queue {
                        s.asking.remove(&me);
                    }
                    s.mailbox.decide(&id, true);
                    if allow.get() {
                        s.allowances.allow(&sender_pane, &folder);
                    }
                    if at_cap {
                        s.allowances.reset(&sender_pane, &folder);
                    }
                });
                bump_activity();
                if let Some(deliver) = deliver.borrow_mut().take() {
                    deliver(id.clone(), cx);
                }
                if !from_modal_queue && allow.get() {
                    let sent_now = with(|s| s.allowances.sent(&sender_pane, &folder));
                    let remaining = task_messages::MESSAGES_PER_TURN.saturating_sub(sent_now);
                    if remaining > 0 {
                        let wb = workbench.clone();
                        let (sp, tf) = (sender_pane.clone(), folder.clone());
                        window.defer(cx, move |window, cx| {
                            let _ = wb.update(cx, |w, cx| {
                                w.approve_allowed_messages(&sp, &tf, remaining, window, cx);
                            });
                        });
                    }
                }
            })
        };
        let dont: crate::tasks::Run = {
            let (id, decided) = (id.clone(), decided.clone());
            Rc::new(move |window, cx| {
                window.close_dialog(cx);
                if decided.replace(true) {
                    return;
                }
                if from_modal_queue {
                    ask_next(me, workbench.clone(), window, cx);
                }
                with(|s| {
                    if from_modal_queue {
                        s.asking.remove(&me);
                    }
                    s.mailbox.decide(&id, false);
                });
                bump_activity();
                if let Some(message) = with(|s| s.mailbox.get(&id).cloned()) {
                    send(&reply_for_no, message_answer(&message, None, false));
                }
            })
        };
        // The window may close with the question up.
        {
            let (id, decided) = (id.clone(), decided.clone());
            let reply = reply.clone();
            cx.on_release(move |_, _| {
                if !decided.replace(true) {
                    let queued = with(|s| {
                        if from_modal_queue {
                            s.asking.remove(&me);
                        }
                        s.mailbox.decide(&id, false);
                        if from_modal_queue {
                            s.queued.remove(&me).unwrap_or_default()
                        } else {
                            VecDeque::new()
                        }
                    });
                    failure(&reply, "The window closed.");
                    for waiting in queued {
                        failure(&waiting.reply, "The window closed.");
                    }
                }
            })
            .detach();
        }
        sender.terminal.update(cx, |t, cx| t.request_attention(cx));
        if !crate::agent_notify::app_in_front(cx) {
            window.request_attention();
        }
        let body = message.body.clone();
        #[cfg(debug_assertions)]
        crate::debug_snapshot::note_sheet(
            vec![title.clone(), about.clone(), body.clone()],
            vec![("Send", send_it.clone()), ("Don't Send", dont.clone())],
        );
        let lines: usize = body
            .lines()
            .map(|l| l.chars().count().div_ceil(68).max(1))
            .sum();
        crate::alert::Alert::new(title)
            .message(about)
            .accessory(Some(440.), move |_, cx| {
                let palette = crate::alert::palette(cx);
                let checked = allow.clone();
                // As wide as the message: the checkbox's long title wraps
                // in it instead of widening the column past the alert.
                div()
                    .w(px(440.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(crate::alert::command_list(body.clone(), lines, &palette))
                    .child(crate::alert::checkbox(
                        "allow-messages",
                        allow_label.clone(),
                        checked.get(),
                        move |window, _| {
                            checked.set(!checked.get());
                            window.refresh();
                        },
                    ))
                    .into_any_element()
            })
            .button("Send", move |window, cx| send_it(window, cx))
            .button("Don't Send", move |window, cx| dont(window, cx))
            .escape(1)
            .show(window, cx);
    }

    /// `impulse tasks reply` (get_task_reply): the reply to the last message
    /// the caller sent that workspace.
    pub(crate) fn task_reply(
        &mut self,
        request: &ControlRequest,
        cwd: String,
        terminal: Option<Entity<TerminalView>>,
        reply: ReplyTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(terminal) = terminal else {
            return failure(&reply, "Run this inside an Impulse terminal.");
        };
        let Command::Tasks(Tasks::Reply { task, wait }) = request.parsed() else {
            return failure(&reply, "usage: impulse tasks reply <task>|--main");
        };
        let json = request.wants_json();
        let caller = terminal.read(cx).agent.id.clone();
        let caller_root = self
            .workspace_of_terminal(&terminal)
            .map(|w| task_registry::canonical(&w.root.to_string_lossy()));
        // The reply saved in the repository, for a message sent before
        // Impulse restarted.
        let work = cx.background_spawn(async move {
            let resolved = resolve_anywhere(&cwd, &task)?;
            let saved = caller_root.and_then(|root| {
                let common = impulse_git::branches::common_git_directory(&resolved.main)?;
                let replies = task_messages::saved_replies(&common);
                task_messages::saved_reply(&replies, &root, &resolved.folder).cloned()
            });
            Ok::<_, String>((resolved, saved))
        });
        cx.spawn_in(window, async move |_, cx| {
            let (resolved, saved) = match work.await {
                Ok(found) => found,
                Err(message) => return failure(&reply, message),
            };
            let Some(message) = with(|s| s.mailbox.last_sent(&caller, &resolved.folder).cloned())
            else {
                return match saved {
                    Some(saved) => send(
                        &reply,
                        message_answer(
                            &saved.message(),
                            Some("Saved in the repository: the last reply to a message from this workspace, sent from another terminal or before Impulse restarted."),
                            json,
                        ),
                    ),
                    None => failure(
                        &reply,
                        format!(
                            "You haven't sent {} a message since Impulse started, and it has no reply to you saved from before.",
                            resolved.name
                        ),
                    ),
                };
            };
            match wait {
                Some(timeout) if message.state.is_pending() => {
                    cx.update(|_, cx| {
                        answer_when_replied(message.id, Some(caller), timeout, json, reply, cx)
                    })
                    .ok();
                }
                _ => {
                    let note = message.state.is_pending().then(|| {
                        format!("{} hasn't answered yet. {}", message.agent, later(&message))
                    });
                    send(&reply, message_answer(&message, note.as_deref(), json));
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_lose_control_characters_but_keep_their_lines() {
        assert_eq!(cleaned("a\r\nb\tc\x1b[31m\x07"), "a\nb\tc[31m");
    }

    #[test]
    fn turn_ends_become_replies() {
        let stopped = turn_reply(&AgentHook::Stopped, "Stop", Some("Done."));
        assert_eq!(
            stopped,
            Some(Reply {
                text: Some("Done.".into()),
                ended: TurnEnd::Finished
            })
        );
        assert_eq!(
            turn_reply(
                &AgentHook::Stopped,
                "session.execution.interrupted",
                Some("x")
            )
            .map(|r| r.ended),
            Some(TurnEnd::Interrupted)
        );
        assert_eq!(
            turn_reply(&AgentHook::Failed("429".into()), "StopFailure", None).map(|r| r.ended),
            Some(TurnEnd::Failed("429".into()))
        );
        assert_eq!(
            turn_reply(
                &AgentHook::Failed("429\x1b]52;c;eA==\x07\r\nlimit".into()),
                "StopFailure",
                None
            )
            .map(|r| r.ended),
            Some(TurnEnd::Failed("429]52;c;eA==\nlimit".into()))
        );
        assert_eq!(
            turn_reply(&AgentHook::PromptSubmitted, "UserPromptSubmit", None),
            None
        );
        assert_eq!(
            turn_reply(&AgentHook::AwaitingSubagents, "Stop", None),
            None
        );
        // Printed in the sender's terminal: no escape sequence survives.
        let reply = turn_reply(&AgentHook::Stopped, "Stop", Some("ok\x1b]52;c;eA==\x07"));
        assert_eq!(reply.and_then(|r| r.text).as_deref(), Some("ok]52;c;eA=="));
    }

    #[test]
    fn what_the_user_allowed_ends_with_the_agent() {
        with(|s| s.allowances.allow("allowed-pane", "/r"));
        sender_changed("allowed-pane");
        assert!(!with(|s| s.allowances.is_allowed("allowed-pane", "/r")));
        with(|s| s.allowances.allow("allowed-pane", "/r"));
        agent_gone("allowed-pane", "quit");
        assert!(!with(|s| s.allowances.is_allowed("allowed-pane", "/r")));
    }

    fn queue(pane: &str, sender: &str) -> String {
        with(|s| {
            s.mailbox.add(
                NewMessage {
                    sender: sender.into(),
                    sender_label: "Pi in workspace a (a task of r)".into(),
                    sender_root: "/r/a".into(),
                    target: pane.into(),
                    target_folder: format!("/r/{pane}"),
                    target_name: pane.into(),
                    target_is_main: false,
                    agent: "Claude Code".into(),
                    body: "Check this".into(),
                    mode: Mode::FollowUp,
                },
                true,
                SystemTime::now(),
            )
        })
    }

    #[test]
    fn a_stop_hook_delivers_what_waits_and_the_next_stop_answers_it() {
        let id = queue("stop-pane", "sender");
        let reason = hook_event(
            "stop-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            Some("earlier work"),
        );
        assert!(reason.unwrap().contains("Check this"));
        // The text of the Stop that delivered it isn't its reply.
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Delivered
        );
        assert_eq!(
            hook_event(
                "stop-pane",
                Some("claude"),
                "Stop",
                Some(&AgentHook::Stopped),
                Some("Checked.")
            ),
            None
        );
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Answered(Reply {
                text: Some("Checked.".into()),
                ended: TurnEnd::Finished
            })
        );
    }

    #[test]
    fn a_stop_hook_delivers_a_note_that_nothing_answers() {
        with(|s| {
            s.mailbox.add_note(
                "note-pane",
                "Claude Code",
                "/r/fix",
                "fix",
                "It was archived.",
                SystemTime::now(),
            )
        });
        let stop = || {
            hook_event(
                "note-pane",
                Some("claude"),
                "Stop",
                Some(&AgentHook::Stopped),
                None,
            )
        };
        assert!(stop().unwrap().starts_with("Note from Impulse"));
        assert_eq!(stop(), None);
        // Stopped with Esc after a note, a message that comes next isn't
        // taken for one whose turn was stopped.
        assert!(!with(|s| s.prompted.contains("note-pane")));
    }

    #[test]
    fn an_archive_request_that_ends_unanswered_leaves_the_note_to_come() {
        let asked = |folder: &str| with(|s| s.answering_archive.get(folder).cloned());
        drop(Answering::start("/r/declined".into(), Some("p".into())));
        assert_eq!(asked("/r/declined"), None);
        let answering = Answering::start("/r/archived".into(), Some("p".into()));
        answering.answered();
        drop(answering);
        assert_eq!(asked("/r/archived").as_deref(), Some("p"));
    }

    #[test]
    fn stop_hooks_give_up_after_a_run_of_blocks() {
        for _ in 0..STOP_BLOCKS {
            queue("busy-pane", "sender");
            assert!(hook_event(
                "busy-pane",
                Some("claude"),
                "Stop",
                Some(&AgentHook::Stopped),
                None
            )
            .is_some());
        }
        queue("busy-pane", "sender");
        assert_eq!(
            hook_event(
                "busy-pane",
                Some("claude"),
                "Stop",
                Some(&AgentHook::Stopped),
                None
            ),
            None,
            "left for typing once the agent stops"
        );
        // A tool call starts the count over.
        hook_event("busy-pane", Some("claude"), "PostToolUse", None, None);
        assert!(hook_event(
            "busy-pane",
            Some("claude"),
            "Stop",
            Some(&AgentHook::Stopped),
            None
        )
        .is_some());
    }

    #[test]
    fn a_second_prompt_means_the_turn_was_stopped() {
        let id = queue("esc-pane", "sender");
        with(|s| s.mailbox.delivered(&id));
        let prompt = Some(&AgentHook::PromptSubmitted);
        hook_event("esc-pane", Some("claude"), "UserPromptSubmit", prompt, None);
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Delivered
        );
        hook_event("esc-pane", Some("claude"), "UserPromptSubmit", prompt, None);
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Answered(Reply {
                text: None,
                ended: TurnEnd::Interrupted
            })
        );
    }

    #[test]
    fn antigravitys_stop_continues_with_what_waits_and_the_next_stop_answers() {
        let id = queue("agy-pane", "sender");
        let stop = |message| {
            hook_event(
                "agy-pane",
                Some("agy"),
                "Stop",
                Some(&AgentHook::Stopped),
                message,
            )
        };
        assert!(stop(Some("earlier work")).unwrap().contains("Check this"));
        // The call to the model that carries on is no new turn: the
        // message isn't taken for one that was stopped.
        hook_event(
            "agy-pane",
            Some("agy"),
            "PreInvocation",
            Some(&AgentHook::PromptSubmitted),
            None,
        );
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Delivered
        );
        assert_eq!(stop(Some("Checked.")), None);
        assert_eq!(
            with(|s| s.mailbox.get(&id).unwrap().state.clone()),
            State::Answered(Reply {
                text: Some("Checked.".into()),
                ended: TurnEnd::Finished
            })
        );
        // Stopped with Esc: Antigravity's own Stop says so.
        let second = queue("agy-pane", "sender");
        with(|s| s.mailbox.delivered(&second));
        hook_event(
            "agy-pane",
            Some("agy"),
            "Stop",
            Some(&AgentHook::Interrupted),
            None,
        );
        assert_eq!(
            with(|s| s.mailbox.get(&second).unwrap().state.clone()),
            State::Answered(Reply {
                text: None,
                ended: TurnEnd::Interrupted
            })
        );
    }

    #[test]
    fn antigravitys_blocks_count_until_the_user_starts_a_turn() {
        let stop = || {
            hook_event(
                "agy-blocks",
                Some("agy"),
                "Stop",
                Some(&AgentHook::Stopped),
                None,
            )
        };
        let carry_on = || {
            hook_event(
                "agy-blocks",
                Some("agy"),
                "PreInvocation",
                Some(&AgentHook::PromptSubmitted),
                None,
            )
        };
        for _ in 0..STOP_BLOCKS {
            queue("agy-blocks", "sender");
            assert!(stop().is_some());
            carry_on();
        }
        queue("agy-blocks", "sender");
        assert_eq!(stop(), None, "left for typing once the agent stops");
        // The user's next prompt starts the count over; a later call to
        // the model in the turn doesn't.
        hook_event(
            "agy-blocks",
            Some("agy"),
            "PreInvocation",
            Some(&AgentHook::UsedTool(None)),
            None,
        );
        assert_eq!(stop(), None);
        carry_on();
        assert!(stop().is_some());
    }

    #[test]
    fn codex_notify_doesnt_answer_once_its_stop_hook_does() {
        let id = queue("codex-pane", "sender");
        with(|s| s.mailbox.delivered(&id));
        hook_event(
            "codex-pane",
            Some("codex"),
            "Stop",
            Some(&AgentHook::Stopped),
            Some("Yes."),
        );
        let second = queue("codex-pane", "sender");
        with(|s| s.mailbox.delivered(&second));
        hook_event(
            "codex-pane",
            Some("codex"),
            "agent-turn-complete",
            Some(&AgentHook::Stopped),
            Some("Yes."),
        );
        assert_eq!(
            with(|s| s.mailbox.get(&second).unwrap().state.clone()),
            State::Delivered,
            "the notify after the Stop isn't the next turn's end"
        );
    }

    #[test]
    fn activity_snapshot_reports_newest_messages_draft_hold_and_waits() {
        let first = queue("act-target-1", "act-sender-1");
        let second = queue("act-target-2", "act-sender-2");
        with(|s| {
            s.mailbox.delivered(&first);
            s.mailbox.turn_ended(
                "act-target-1",
                &Reply {
                    text: Some("All tests pass.\nReady to merge.".into()),
                    ended: TurnEnd::Finished,
                },
            );
            s.held.insert("act-target-2".into());
        });
        let wait_id = with(|s| {
            s.graph
                .start("act-sender-2", &["act-target-2".to_string()])
                .unwrap()
        });
        let snap = activity_snapshot_raw();

        let msg2 = snap.messages.iter().find(|m| m.id == second).unwrap();
        let msg1 = snap.messages.iter().find(|m| m.id == first).unwrap();
        let pos2 = snap.messages.iter().position(|m| m.id == second).unwrap();
        let pos1 = snap.messages.iter().position(|m| m.id == first).unwrap();
        assert!(pos2 < pos1, "messages are newest-first");
        assert_eq!(msg2.status, MessageDeliveryStatus::WaitingOnDraft);
        assert_eq!(msg1.status, MessageDeliveryStatus::Replied);
        assert_eq!(
            msg1.reply_preview.as_deref(),
            Some("All tests pass. Ready to merge.")
        );
        assert!(snap.waits.iter().any(|w| {
            w.wait_id == wait_id
                && w.waiter_pane == "act-sender-2"
                && w.target_pane == "act-target-2"
        }));

        with(|s| {
            s.graph.end(wait_id);
            s.held.remove("act-target-2");
        });
        let after = activity_snapshot_raw();
        assert!(!after.waits.iter().any(|w| w.wait_id == wait_id));
    }

    #[test]
    fn drop_revoked_under_always_only_revokes_when_turned_off() {
        assert_eq!(revoke_reason(MessageSetting::Always, None, |_| false), None);
        assert_eq!(
            revoke_reason(MessageSetting::Always, Some("/repo"), |_| false),
            None,
            "Always keeps queued messages even when untrusted"
        );
        assert!(
            revoke_reason(MessageSetting::Off, None, |_| true).is_some(),
            "Off revokes queued messages"
        );
        assert!(revoke_reason(MessageSetting::Off, Some("/repo"), |_| true).is_some());
        assert!(
            revoke_reason(MessageSetting::TrustedProjects, Some("/repo"), |_| false).is_some(),
            "TrustedProjects revokes when trust was revoked"
        );
        assert_eq!(
            revoke_reason(MessageSetting::TrustedProjects, Some("/repo"), |_| true),
            None
        );
        assert!(
            revoke_reason(MessageSetting::Ask, Some("/repo"), |_| true).is_some(),
            "Ask revokes messages let through only by trust"
        );
        assert_eq!(
            revoke_reason(MessageSetting::Ask, None, |_| false),
            None,
            "Ask keeps messages explicitly approved by the user"
        );
    }

    #[test]
    fn compact_preview_collapses_lines_and_truncates_without_full_join() {
        assert_eq!(compact_preview("", 10), "");
        assert_eq!(compact_preview("   \n\t\n  ", 10), "");
        assert_eq!(compact_preview("  hello \n\n  world  ", 20), "hello world");
        assert_eq!(compact_preview("abc\ndef", 3), "abc…");
        assert_eq!(compact_preview("abc\ndef", 4), "abc …");
        assert_eq!(compact_preview("abc\n\n", 3), "abc");
        assert_eq!(compact_preview("hello", 0), "…");
        assert_eq!(compact_preview("   ", 0), "");
    }

    #[test]
    fn activity_subscribers_coalesce_bursts_and_prune_when_dropped() {
        let rx = subscribe_activity();
        // Multiple rapid bumps coalesce into a single buffered notification.
        for _ in 0..20 {
            bump_activity();
        }
        assert_eq!(rx.len(), 1, "burst coalesces to one pending signal");
        assert!(rx.try_recv().is_ok());
        drop(rx);
        // Dropping unsubscribes cleanly on the next bump.
        bump_activity();
    }

    #[test]
    fn subagent_activity_bumps_watchers_without_changing_chrome_revision() {
        let rx = subscribe_activity();
        let chrome_before = activity_revision();
        let view_before = activity_view_revision();
        for _ in 0..100 {
            bump_subagent_activity();
        }
        let chrome_delta = activity_revision().saturating_sub(chrome_before);
        let view_after = activity_view_revision();
        assert!(
            view_after.1.saturating_sub(view_before.1) >= 100,
            "subagent revision increments on every bump"
        );
        assert!(
            chrome_delta < 50,
            "subagent updates must not increment chrome ACTIVITY_REV (delta={chrome_delta})"
        );
        assert_eq!(rx.len(), 1, "subagent bursts coalesce to one signal");
        assert!(
            rx.try_recv().is_ok(),
            "subagent updates wake subscribed AgentActivityView"
        );
    }
}
