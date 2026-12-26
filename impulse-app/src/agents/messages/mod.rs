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

use futures::FutureExt as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{div, prelude::*, px, App, AsyncApp, Context, Entity, EntityId, WeakEntity, Window};
use impulse_kit::agents::event_log::{
    truncate_cleanly, would_create_follower_cycle, would_create_wait_cycle, write_last_turn,
    AgentEventKind, AgentEventLog, EventFilter, FollowerEdge, FollowerEventMask, NewLifecycleEvent,
    SavedLastTurn,
};
use impulse_kit::agents::state_machine::{AgentHook, AgentState};
use impulse_kit::agents::task_messages::{
    self, typing, AgentActivity, Allowances, Mailbox, Message, Mode, NewMessage, Reply, SavedReply,
    State, TurnEnd, Typing, WaitGraph,
};
use impulse_kit::agents::task_requests::{self, MessageDecision, MessageRequest, MessageSetting};
use impulse_kit::git::task_registry;
use impulse_protocol::agent_tools::{
    hook_reply, AgentEventsAnswer, AgentPane, PolledAgentEvent, SubscribeTaskAnswer, TaskMessage,
};
use impulse_protocol::command::{Command, Target, Tasks};
use impulse_protocol::control::{ControlRequest, ControlResponse, BRIEF_LIMIT};

use crate::agents::tracker::TurnOrigin;
use crate::settings::store::SettingsStore;
use crate::terminal::view::TerminalView;
use crate::workbench::workspace::{Kind, Surface};
use crate::workbench::Workbench;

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
/// Grace window during which a freshly launched agent task counts as busy
/// before its process or first turn hook reports in (`create_task` -> `wait_for_task`).
const TASK_STARTING_GRACE: Duration = Duration::from_secs(20);
/// Maximum characters of a child's `last_turn_message` included in a lifecycle note.
const LIFECYCLE_NOTE_MESSAGE_LIMIT: usize = 3_000;
/// Maximum number of archived task folders retained in `Store::told_archived`
/// for Undo/Restore notifications.
const MAX_TOLD_ARCHIVED: usize = 64;

/// Per-follower subscription entry on a task workspace folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FollowerEntry {
    pub pane: String,
    /// Canonical workspace folder of the follower's terminal (used for DAG
    /// cycle checks and per-turn message suppression).
    pub folder: String,
    pub mask: FollowerEventMask,
}

/// Result of `hook_event_full` on an incoming hook event.
#[derive(Clone, Debug, Default)]
pub(crate) struct HookMailboxOutcome {
    pub delivered: Option<String>,
    pub next_origin: Option<TurnOrigin>,
    pub async_replies: Vec<AsyncReplyNotice>,
    pub answered_senders: HashSet<String>,
    pub ignored_duplicate: bool,
}

/// Async reply notice queued when a non-waited `send_to_task(wait: false)`
/// message transitions to `State::Answered(reply)`.
#[derive(Clone, Debug)]
pub(crate) struct AsyncReplyNotice {
    pub sender_pane: String,
    pub target_folder: String,
    pub target_name: String,
    pub target_agent: String,
    pub reply: Reply,
}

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
    /// The panes subscribed to lifecycle notes for a task, by its canonical
    /// folder: those whose agent started it, asked to finish it, or called
    /// `subscribe_task`. Kept alive until the task is archived.
    followers: HashMap<String, Vec<FollowerEntry>>,
    /// The followers that heard a task was archived, who hear if it's restored.
    told_archived: HashMap<String, Vec<FollowerEntry>>,
    /// Insertion order for bounding `told_archived`.
    told_archived_order: VecDeque<String>,
    /// Explicit `(follower_folder, child_folder)` unsubscriptions so `TaskRecord::requested_from`
    /// fallback doesn't re-subscribe an agent that unsubscribed.
    unsubscribed: HashSet<(String, String)>,
    /// Tasks being archived for a pane's own request, whose answer tells it.
    answering_archive: HashMap<String, String>,
    /// Startup grace deadlines for newly created agent tasks (`folder_busy`).
    starting_until: HashMap<String, Instant>,
    /// Task folders launched with an initial brief in this run.
    briefed_folders: HashSet<String>,
    /// Structured 500-event ring buffer for `poll_agent_events`.
    event_log: AgentEventLog,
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

/// Push-notification channels for event-driven `wait_for_task`,
/// `poll_agent_events(wait: true)`, and `answer_when_replied`.
static LIFECYCLE_WATCHERS: OnceLock<Mutex<Vec<async_channel::Sender<()>>>> = OnceLock::new();

pub(crate) fn subscribe_lifecycle() -> async_channel::Receiver<()> {
    let (tx, rx) = async_channel::bounded(1);
    if let Ok(mut watchers) = LIFECYCLE_WATCHERS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        watchers.retain(|w| !w.is_closed());
        watchers.push(tx);
    }
    rx
}

pub(crate) fn notify_lifecycle_watchers() {
    let Some(lock) = LIFECYCLE_WATCHERS.get() else {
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
    notify_lifecycle_watchers();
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
    pub body: String,
    pub body_preview: String,
    pub reply: Option<String>,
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

/// `text` on one line, cut at `max_chars`.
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

/// [`compact_preview`] of Markdown an agent wrote, without its marks.
pub(crate) fn markdown_preview(text: &str, max_chars: usize) -> String {
    let (start, more) = impulse_kit::markdown_blocks::message_text(text);
    let mut preview = compact_preview(&start, max_chars);
    if preview.is_empty() {
        // Marks alone: a rule, an empty heading. Still reveal hidden/bidi characters.
        let revealed = impulse_kit::hidden_text::revealed_prose(text);
        return compact_preview(&revealed, max_chars);
    }
    if more && !preview.ends_with('…') {
        preview.push('…');
    }
    preview
}

/// The preview of `reply`, `described`: an agent's text without its marks,
/// or what happened instead as it is.
pub(crate) fn reply_preview(reply: &Reply, described: &str) -> Option<String> {
    let said = reply.ended == TurnEnd::Finished
        && reply.text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let preview = if said {
        markdown_preview(described, PREVIEW)
    } else {
        compact_preview(described, PREVIEW)
    };
    (!preview.is_empty()).then_some(preview)
}

/// How much of a message or its reply a row has.
pub(crate) const PREVIEW: usize = 180;

/// Concise human label for a pane id from open workspaces when available.
fn pane_labels_from_app(cx: &App) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    for (workbench, _) in crate::workbench::session::workbenches(cx) {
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
            let (reply, reply_preview) = match &m.state {
                State::Answered(reply) => {
                    let described = reply.describe(&m.agent);
                    let prev = reply_preview(reply, &described);
                    let full = (!described.trim().is_empty()).then_some(described);
                    (full, prev)
                }
                _ => (None, None),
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
                body: m.body.clone(),
                body_preview: if m.note_about.is_some() {
                    // Impulse's own words.
                    compact_preview(&m.body, PREVIEW)
                } else {
                    markdown_preview(&m.body, PREVIEW)
                },
                reply,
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
    for (workbench, _) in crate::workbench::session::workbenches(cx) {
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

use crate::util::{path_name as name_of, send_control_reply as send};

fn failure(reply: &ReplyTo, message: impl Into<String>) {
    send(reply, ControlResponse::failure(message));
}

fn short(pane: &str) -> String {
    pane.to_lowercase().chars().take(8).collect()
}

/// The text as the agent gets it: no control characters but tab and line
/// ends, as a paste carries them.
pub(crate) fn cleaned(text: &str) -> String {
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
    pub requested_tool: Option<String>,
    pub last_tool: Option<String>,
    pub turn_ended: Option<String>,
    pub last_message: Option<String>,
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
    for (workbench, _) in crate::workbench::session::workbenches(cx) {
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
                        requested_tool: tracker.requested_tool().map(String::from),
                        last_tool: tracker.last_tool.clone(),
                        turn_ended: tracker.turn_ended_label().map(String::from),
                        last_message: tracker.last_turn_message.clone(),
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
            needs_input: a.state == AgentState::NeedsInput,
            requested_tool: a.requested_tool.clone(),
            last_tool: a.last_tool.clone(),
            turn_ended: a.turn_ended.clone(),
            last_message: a.last_message.as_deref().map(|m| truncate_cleanly(m, 500)),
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
    current: Option<(EntityId, &Workbench)>,
    cx: &mut App,
) {
    let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
        return failure(&reply, "That message is gone.");
    };
    if !message.is_pending() {
        return send(&reply, message_answer(&message, None, json));
    }
    let edge = match caller {
        Some(caller) => {
            match start_wait_edge(&caller, std::slice::from_ref(&message.target), current, cx) {
                Ok(edge) => {
                    bump_activity();
                    Edge(Some(edge))
                }
                Err(_) => {
                    let note = circle_note(&message);
                    return send(&reply, message_answer(&message, Some(&note), json));
                }
            }
        }
        None => Edge(None),
    };
    let rx = subscribe_lifecycle();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _edge = edge;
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
                return;
            }
            let Some(message) = with(|s| s.mailbox.get(&id).cloned()) else {
                return failure(&reply, "That message is gone.");
            };
            if !message.is_pending() {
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
                if message.is_pending() {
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
    let notes_on = notifications_enabled(cx);
    with(|s| {
        if !notes_on {
            let before = s.mailbox.all().len();
            let drop_notes: Vec<String> = s
                .mailbox
                .queued_for(pane)
                .into_iter()
                .filter_map(|m| m.note_about.clone())
                .collect();
            for about in drop_notes {
                s.mailbox.withdraw_notes(pane, &about);
            }
            if s.mailbox.all().len() != before {
                bump_activity();
            }
        }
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
                crate::workbench::trust::is_trusted,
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
            cx.defer(crate::settings::badge::update);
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
    let busy = matches!(state, AgentState::Working | AgentState::NeedsInput);
    // An extension waiting for messages.
    if let Some(inbox) = with(|s| s.inbox.remove(pane)) {
        if !inbox.reply.is_closed() {
            if let Some(handed) = with(|s| s.mailbox.hand_out(pane)) {
                bump_activity();
                let incoming_origin = if handed.is_note() {
                    TurnOrigin::SystemNote
                } else {
                    TurnOrigin::AgentMessage(handed.sender.clone())
                };
                let handed_mode = handed.mode;
                let pi_like = matches!(agent_id.as_str(), "pi" | "omp");
                terminal.update(cx, |t, _| {
                    if !busy || (handed_mode == Mode::FollowUp && !pi_like) {
                        // Either idle or queued by an extension that starts a distinct next turn;
                        // never overwrite a currently running turn's origin.
                        t.agent.next_turn_origin = Some(merge_turn_origin(
                            t.agent.next_turn_origin.take(),
                            incoming_origin,
                        ));
                    } else {
                        // Mode::Steer (or Pi / Oh My Pi absorbing FollowUp while busy into the
                        // current run before emitting a single Stop) folds into the running turn.
                        t.agent.turn_origin =
                            merge_turn_origin(Some(t.agent.turn_origin.clone()), incoming_origin);
                    }
                });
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
            let batch_origin = batch_turn_origin(&queued);
            let text = queued
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            let was_held = with(|s| {
                for message in &queued {
                    s.mailbox.delivered(&message.id);
                }
                s.typed.insert(pane.to_string(), Instant::now());
                s.held.remove(pane)
            });
            bump_activity();
            if was_held {
                cx.defer(crate::settings::badge::update);
            }
            // Sent with Return only at a prompt the agent reported: at one
            // that's only guessed (silence, a stopped spinner) an approval
            // may be open, and the Return would answer it. Then it waits
            // in the prompt for the user to send.
            terminal.update(cx, |view, cx| {
                view.agent.next_turn_origin = Some(batch_origin);
                view.agent
                    .pending_hook_notes
                    .retain(|(conv, _)| conv.is_some());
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
                cx.defer(crate::settings::badge::update);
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

/// Compute the [`TurnOrigin`] for a batch of delivered `Mailbox` entries:
/// if any entry is an inter-agent message (`!is_note()`), the turn is
/// `AgentMessage`; only when *every* entry is a system note is it quieted as
/// `SystemNote`.
fn batch_turn_origin(messages: &[Message]) -> TurnOrigin {
    if let Some(msg) = messages.iter().find(|m| !m.is_note()) {
        TurnOrigin::AgentMessage(msg.sender.clone())
    } else {
        TurnOrigin::SystemNote
    }
}

fn merge_turn_origin(existing: Option<TurnOrigin>, incoming: TurnOrigin) -> TurnOrigin {
    match (existing, incoming) {
        (
            Some(existing @ (TurnOrigin::InitialBrief | TurnOrigin::AgentMessage(_))),
            TurnOrigin::SystemNote,
        ) => existing,
        (_, incoming) => incoming,
    }
}

/// A turn of `pane`'s agent ended: the messages delivered to it before
/// now are answered with `reply`, saved in their repository so the
/// reply outlives this run, and any non-waited async `send_to_task(wait: false)`
/// sender is queued for an async reply wakeup note.
fn answer(s: &mut Store, pane: &str, reply: &Reply) -> (Vec<AsyncReplyNotice>, HashSet<String>) {
    let now = SystemTime::now();
    let answered = s.mailbox.turn_ended(pane, reply);
    if !answered.is_empty() {
        bump_activity();
    }
    let mut async_notices = Vec::new();
    let mut answered_senders = HashSet::new();
    let mut saved = Vec::new();
    for id in &answered {
        let Some(message) = s.mailbox.get(id) else {
            continue;
        };
        if !message.sender.is_empty() {
            answered_senders.insert(message.sender.clone());
        }
        if let Some(record) = SavedReply::from_message(message, now) {
            saved.push(record);
        }
        // Trigger 6: Async reply wakeup (`send_to_task` with `wait: false`).
        // If `message.sender` is not currently waiting on `pane` in `WaitGraph`,
        // wake the sender with a one-way note delivering the reply!
        if !message.sender.is_empty() && !s.graph.waits_on(&message.sender).contains(&pane) {
            async_notices.push(AsyncReplyNotice {
                sender_pane: message.sender.clone(),
                target_folder: message.target_folder.clone(),
                target_name: message.target_name.clone(),
                target_agent: message.agent.clone(),
                reply: reply.clone(),
            });
        }
    }
    if !saved.is_empty() {
        std::thread::spawn(move || save_replies(saved));
    }
    (async_notices, answered_senders)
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
        s.terminals.remove(pane);
        s.typed.remove(pane);
        s.followers.retain(|_, entries| {
            entries.retain(|e| e.pane != pane);
            !entries.is_empty()
        });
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
    if terminal.asks_something() {
        let agent = terminal
            .agent
            .agent
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        cx.emit(crate::agents::tracker::AgentSignal::ReturnHeld(agent));
        return;
    }
    let queued: Vec<Message> = with(|s| s.mailbox.queued_for(pane).into_iter().cloned().collect());
    if queued.is_empty() {
        return;
    }
    let text = queued
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    if !terminal.paste_into_program(&format!("\n\n{text}"), false, cx) {
        return;
    }
    let was_held = with(|s| {
        for message in &queued {
            s.mailbox.delivered(&message.id);
        }
        s.held.remove(pane)
    });
    if was_held {
        gpui_kit::App::defer(cx, crate::settings::badge::update);
    }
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
) -> HashSet<String> {
    let (async_notices, answered_senders) = with(|s| {
        if turn_ended
            && !reports_by_hook
            && matches!(before, AgentState::Working | AgentState::NeedsInput)
        {
            answer(
                s,
                pane,
                &Reply {
                    text: None,
                    ended: TurnEnd::Finished,
                },
            )
        } else {
            (Vec::new(), HashSet::new())
        }
    });
    if !async_notices.is_empty() {
        deliver_async_reply_notices(async_notices, cx);
    }
    let anything = with(|s| s.mailbox.next_for(pane).is_some());
    if anything {
        pump(pane, cx);
    }
    answered_senders
}

/// Complete a synthetic `Stopped` turn when `AwaitingSubagents` times out /
/// finishes without a new hook (`TerminalView::schedule_report_wait`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn complete_synthetic_stop(
    pane: String,
    folder: String,
    agent_name: String,
    origin: TurnOrigin,
    last_message: Option<String>,
    last_tool: Option<String>,
    messaged_folders: HashSet<String>,
    called_finish: bool,
    cx: &mut App,
) {
    let (async_notices, answered_senders) = with(|s| {
        let reply = Reply {
            text: last_message.clone(),
            ended: TurnEnd::Finished,
        };
        s.prompted.remove(&pane);
        answer(s, &pane, &reply)
    });
    if !async_notices.is_empty() {
        deliver_async_reply_notices(async_notices, cx);
    }
    on_turn_completed(
        pane.clone(),
        folder,
        agent_name,
        origin,
        TurnEnd::Finished,
        last_message,
        last_tool,
        messaged_folders,
        called_finish,
        answered_senders,
        cx,
    );
    if with(|s| s.mailbox.next_for(&pane).is_some()) {
        pump(&pane, cx);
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
#[cfg(test)]
pub(crate) fn hook_event(
    pane: &str,
    agent: Option<&str>,
    event: &str,
    hook: Option<&AgentHook>,
    message: Option<&str>,
) -> Option<String> {
    hook_event_full(pane, agent, event, hook, message).delivered
}

pub(crate) fn hook_event_full(
    pane: &str,
    agent: Option<&str>,
    event: &str,
    hook: Option<&AgentHook>,
    message: Option<&str>,
) -> HookMailboxOutcome {
    with(|s| {
        let mut async_replies = Vec::new();
        let mut answered_senders = HashSet::new();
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
                    let (notices, senders) = answer(
                        s,
                        pane,
                        &Reply {
                            text: None,
                            ended: TurnEnd::Interrupted,
                        },
                    );
                    async_replies.extend(notices);
                    answered_senders.extend(senders);
                    s.prompted.remove(pane);
                }
            }
            _ => {}
        }
        // Codex's notify program reports the turn's end too; with its Stop
        // hook installed, the hook (which comes first) speaks for it.
        let from_notify =
            agent == Some("codex") && event == "agent-turn-complete" && s.stop_hooks.contains(pane);
        if from_notify {
            return HookMailboxOutcome {
                ignored_duplicate: true,
                ..Default::default()
            };
        }
        if let Some(reply) = hook.and_then(|hook| turn_reply(hook, event, message)) {
            let (notices, senders) = answer(s, pane, &reply);
            async_replies.extend(notices);
            answered_senders.extend(senders);
            s.prompted.remove(pane);
        }
        let stop_hook = matches!(agent, Some("claude" | "codex" | "agy")) && event == "Stop";
        if agent == Some("agy") && event == "Stop" {
            s.continued.remove(pane);
        }
        if !stop_hook || hook != Some(&AgentHook::Stopped) {
            return HookMailboxOutcome {
                delivered: None,
                next_origin: None,
                async_replies,
                answered_senders,
                ignored_duplicate: false,
            };
        }
        let queued: Vec<Message> = s.mailbox.queued_for(pane).into_iter().cloned().collect();
        let blocks = s.stop_blocks.get(pane).copied().unwrap_or(0);
        if queued.is_empty() || blocks >= STOP_BLOCKS {
            return HookMailboxOutcome {
                delivered: None,
                next_origin: None,
                async_replies,
                answered_senders,
                ignored_duplicate: false,
            };
        }
        let origin = batch_turn_origin(&queued);
        s.stop_blocks.insert(pane.to_string(), blocks + 1);
        if agent == Some("agy") {
            s.continued.insert(pane.to_string());
        }
        // As a prompt would: stopped with Esc, no Stop comes, and the
        // next prompt says so. Impulse's notes have no answer to miss.
        if queued.iter().any(|m| !m.is_note()) {
            s.prompted.insert(pane.to_string());
        }
        for message in &queued {
            s.mailbox.delivered(&message.id);
        }
        bump_activity();
        HookMailboxOutcome {
            delivered: Some(
                queued
                    .iter()
                    .map(|m| m.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n---\n\n"),
            ),
            next_origin: Some(origin),
            async_replies,
            answered_senders,
            ignored_duplicate: false,
        }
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
    let mut took_back = false;
    let serial = with(|s| {
        if let Some(id) = &ack {
            if s.mailbox.acknowledge(&pane, id) {
                bump_activity();
            }
        }
        if s.mailbox.take_back(&pane) > 0 {
            took_back = true;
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
    if took_back {
        terminal.update(cx, |t, _| {
            if t.agent.next_turn_origin == Some(TurnOrigin::SystemNote) {
                t.agent.next_turn_origin = None;
            }
        });
    }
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

/// Have the agent in `terminal` subscribed to lifecycle notes for the task at
/// `folder` (all events enabled by default). False when no agent runs there or
/// when `terminal` is in `folder` itself (children never follow themselves or
/// create cycles).
pub(crate) fn follow_task(
    folder: &str,
    terminal: &Entity<TerminalView>,
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> bool {
    follow_task_with_mask(folder, terminal, FollowerEventMask::all(), current, cx).is_ok()
}

/// Subscribe `terminal` for `finish_task` without clobbering an existing
/// narrowed `FollowerEventMask` (merely ensuring `finish_ready` and `archived`
/// are enabled).
pub(crate) fn follow_task_for_finish(
    folder: &str,
    terminal: &Entity<TerminalView>,
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> bool {
    let pane = terminal.read(cx).agent.id.clone();
    let target = normalize_workspace_folder(folder);
    let existing = with(|s| {
        s.followers
            .get(&target)
            .and_then(|entries| entries.iter().find(|e| e.pane == pane).map(|e| e.mask))
    });
    let mut finish_mask = FollowerEventMask::none();
    finish_mask.finish_ready = true;
    finish_mask.archived = true;
    let wanted = match existing {
        Some(prev) => prev.union(finish_mask),
        None => FollowerEventMask::all(),
    };
    follow_task_with_mask(&target, terminal, wanted, current, cx).is_ok()
}

/// Normalize a folder (which may be a subdirectory `cwd` inside a worktree or
/// main checkout) to the canonical git worktree/repository root when possible.
fn normalize_workspace_folder(folder: &str) -> String {
    impulse_git::branches::repo_root(folder)
        .map(|r| task_registry::canonical(r.trim_end_matches('/')))
        .unwrap_or_else(|| task_registry::canonical(folder))
}

fn terminal_workspace_folder(
    terminal: &Entity<TerminalView>,
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> String {
    let wanted = terminal.entity_id();
    for (workbench, _) in crate::workbench::session::workbenches(cx) {
        let workbench = match current {
            Some((id, current)) if id == workbench.entity_id() => current,
            _ => workbench.read(cx),
        };
        for workspace in &workbench.workspaces {
            if workspace.kind == Kind::Folder
                && workspace
                    .all_surfaces()
                    .filter_map(Surface::terminal)
                    .any(|t| t.entity_id() == wanted)
            {
                return task_registry::canonical(&workspace.root.to_string_lossy());
            }
        }
    }
    let cwd = terminal.read(cx).cwd.clone();
    impulse_git::branches::repo_root(&cwd)
        .map(|r| task_registry::canonical(r.trim_end_matches('/')))
        .unwrap_or_else(|| task_registry::canonical(&cwd))
}

fn all_pane_folders(current: Option<(EntityId, &Workbench)>, cx: &App) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (workbench, _) in crate::workbench::session::workbenches(cx) {
        let workbench = match current {
            Some((id, current)) if id == workbench.entity_id() => current,
            _ => workbench.read(cx),
        };
        for workspace in &workbench.workspaces {
            if workspace.kind != Kind::Folder {
                continue;
            }
            let folder = task_registry::canonical(&workspace.root.to_string_lossy());
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                map.insert(terminal.read(cx).agent.id.clone(), folder.clone());
            }
        }
    }
    map
}

fn pane_has_live_agent(s: &Store, pane: &str, cx: &App) -> bool {
    let Some(terminal) = s.terminals.get(pane).and_then(|w| w.upgrade()) else {
        return false;
    };
    let tracker = &terminal.read(cx).agent;
    tracker.agent.is_some() && tracker.state() != Some(AgentState::Exited)
}

fn live_follower_edges(s: &Store, cx: &App) -> Vec<FollowerEdge> {
    s.followers
        .iter()
        .flat_map(|(target, entries)| {
            entries
                .iter()
                .filter(|e| pane_has_live_agent(s, &e.pane, cx))
                .map(move |e| FollowerEdge {
                    follower_pane: e.pane.clone(),
                    follower_folder: e.folder.clone(),
                    target_folder: target.clone(),
                })
        })
        .collect()
}

fn start_wait_edge(
    caller: &str,
    targets: &[String],
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> Result<u64, ()> {
    let pane_folders = all_pane_folders(current, cx);
    with(|s| {
        let existing_followers = live_follower_edges(s, cx);
        let wait_edges: Vec<(String, String)> = s
            .graph
            .edges()
            .iter()
            .map(|(_, from, to)| (from.clone(), to.clone()))
            .collect();
        if would_create_wait_cycle(
            caller,
            targets,
            &existing_followers,
            &wait_edges,
            &pane_folders,
        ) {
            return Err(());
        }
        s.graph.start(caller, targets).map_err(|_| ())
    })
}

pub(crate) fn follow_task_with_mask(
    folder: &str,
    terminal: &Entity<TerminalView>,
    mask: FollowerEventMask,
    current: Option<(EntityId, &Workbench)>,
    cx: &App,
) -> Result<FollowerEventMask, String> {
    let tracker = &terminal.read(cx).agent;
    if tracker.agent.is_none() {
        return Err("No coding agent is running in this terminal.".into());
    }
    let pane = tracker.id.clone();
    let follower_folder = terminal_workspace_folder(terminal, current, cx);
    let target_folder = task_registry::canonical(folder);
    let target_panes: Vec<String> = agents_at(&target_folder, current, cx)
        .into_iter()
        .map(|a| a.pane)
        .collect();
    let pane_folders = all_pane_folders(current, cx);

    let cycle = with(|s| {
        let existing = live_follower_edges(s, cx);
        let wait_edges: Vec<(String, String)> = s
            .graph
            .edges()
            .iter()
            .map(|(_, from, to)| (from.clone(), to.clone()))
            .collect();
        would_create_follower_cycle(
            &pane,
            &follower_folder,
            &target_folder,
            &target_panes,
            &existing,
            &wait_edges,
            &pane_folders,
        )
    });
    if cycle {
        return Err(
            "Refusing subscription: following that workspace would create a cycle in the follower/wait graph."
                .into(),
        );
    }

    remember(&pane, terminal);
    let effective = with(|s| {
        s.unsubscribed
            .remove(&(follower_folder.clone(), target_folder.clone()));
        let entries = s.followers.entry(target_folder).or_default();
        if let Some(existing) = entries.iter_mut().find(|e| e.pane == pane) {
            existing.folder = follower_folder;
            existing.mask = mask;
            existing.mask
        } else {
            entries.push(FollowerEntry {
                pane,
                folder: follower_folder,
                mask,
            });
            mask
        }
    });
    Ok(effective)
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

fn record_told_archived(s: &mut Store, folder: String, entries: Vec<FollowerEntry>) {
    s.told_archived_order.retain(|f| f != &folder);
    s.told_archived_order.push_back(folder.clone());
    s.told_archived.insert(folder, entries);
    while s.told_archived.len() > MAX_TOLD_ARCHIVED {
        if let Some(oldest) = s.told_archived_order.pop_front() {
            s.told_archived.remove(&oldest);
        } else {
            break;
        }
    }
}

/// An archived task is back (Undo, Restore Task): the agents told it was
/// archived are told that too, or never hear of either, and are told again
/// when it's next archived.
pub(crate) fn tell_task_restored(folder: &str, cx: &mut App) {
    let folder = task_registry::canonical(folder);
    let told = with(|s| {
        s.told_archived_order.retain(|f| f != &folder);
        let told = s.told_archived.remove(&folder).unwrap_or_default();
        s.followers.insert(folder.clone(), told.clone());
        told
    });
    if !notifications_enabled(cx) {
        return;
    }
    for entry in told {
        if !entry.mask.archived {
            continue;
        }
        let Some(agent) = running_agent(&entry.pane, cx) else {
            continue;
        };
        if with(|s| s.mailbox.withdraw_notes(&entry.pane, &folder)) {
            continue;
        }
        let text = format!(
            "The user brought the task {} back after it was archived: its folder {folder} and its branch are there again, and what was merged stays merged. No answer is needed.",
            name_of(&folder)
        );
        send_note(&entry.pane, &agent, &folder, &text, cx);
    }
}

mod workbench;
#[allow(unused_imports)]
use workbench::*;
#[allow(unused_imports)]
pub(crate) use workbench::{
    active_follower_subscriptions, clear_task_starting, deliver_async_reply_notices,
    emit_folder_event, folder_busy, folder_has_agent_brief, is_task_starting, mark_task_briefed,
    mark_task_starting, notify_followers_exited, notify_followers_finish_outcome,
    notify_followers_needs_input, on_turn_completed, persist_last_turn_for_folder,
    recent_lifecycle_events, record_lifecycle_event, should_emit_turn_end_note, start_waiting,
    stop_waiting, withdraw_followers_queued_notes,
};

#[cfg(test)]
mod tests;
