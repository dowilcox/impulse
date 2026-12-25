//! Messages one agent sends another's terminal (`impulse tasks send`, the
//! MCP server's send_to_task), as Impulse keeps them while it runs: each
//! message's id and state, the reply its receiver gave, who is waiting on
//! whom (so two agents never wait on each other), what the user allowed
//! for the rest of the run, and whether typing a message into a terminal
//! would land on the user's own draft. No UI and no processes: the app
//! drives these from its control socket and its terminals' hooks.
//!
//! A message goes through these states:
//!
//! - **awaiting approval**: the user is asked first;
//! - **queued**: allowed, waiting for the receiver to take it (its turn to
//!   end, its extension to ask for it, or the user's draft to go);
//! - **handed out**: given to the receiver's extension, not yet
//!   acknowledged (it goes back in the queue if the extension never says
//!   it delivered it);
//! - **delivered**: the agent has it;
//! - **answered**: a turn ended after it was delivered, and that turn's
//!   last text is the reply;
//! - **declined** or **failed**: the user said no, or the agent quit.
//!
//! Impulse's own notes ("the task you started is archived",
//! [`Mailbox::add_note`]) go the same way, and stay in [`State::Delivered`]
//! once delivered (never answered, and pruned with other finished messages).
//!
//! Panes are named by any string the app keeps stable for a terminal.
//!
//! Messages live in memory for the run, but the last reply each workspace
//! gave each sender's workspace is also saved in the repository's
//! `.git/impulse/replies.json` ([`SavedReply`]), so a reply written before
//! Impulse restarted can still be read.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::git::task_registry::{join, TaskRegistry};
use crate::safe_fs;

/// How many messages one pane may send one task (or the main checkout) in
/// a turn the user started, before the user is asked again even when they
/// allowed messages for the run: two agents can't bounce messages back and
/// forth unattended.
pub const MESSAGES_PER_TURN: usize = 5;

/// How many answered, declined or failed messages are kept (their replies
/// can still be read); the oldest go first.
pub const KEEP_FINISHED: usize = 500;

/// How a message reaches an agent that's mid-turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Once the agent has finished what it's doing (Pi's `followUp`).
    FollowUp,
    /// As soon as its current tool calls finish, before it next asks its
    /// model (Pi's `steer`, `--now`).
    Steer,
}

impl Mode {
    /// The name Pi's `deliverAs` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::FollowUp => "followUp",
            Mode::Steer => "steer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    AwaitingApproval,
    Queued,
    HandedOut,
    Delivered,
    Answered(Reply),
    Declined,
    Failed(String),
}

impl State {
    /// The word `--json` and the MCP tools use.
    pub fn name(&self) -> &'static str {
        match self {
            State::AwaitingApproval => "awaiting approval",
            State::Queued => "queued",
            State::HandedOut => "handed out",
            State::Delivered => "delivered",
            State::Answered(_) => "answered",
            State::Declined => "declined",
            State::Failed(_) => "failed",
        }
    }

    /// Still on its way or being worked on: the receiving task counts as
    /// busy (`tasks wait`).
    pub fn is_pending(&self) -> bool {
        matches!(
            self,
            State::AwaitingApproval | State::Queued | State::HandedOut | State::Delivered
        )
    }
}

/// How the turn that answers a message ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnEnd {
    Finished,
    /// Stopped by the user (Esc) before it finished.
    Interrupted,
    /// Ended on an error (an API error, say).
    Failed(String),
}

/// What came back: the agent's last text in the turn (when it says), and
/// how the turn ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub text: Option<String>,
    pub ended: TurnEnd,
}

impl Reply {
    /// The reply as the sender reads it: the agent's text, or what
    /// happened instead.
    pub fn describe(&self, agent: &str) -> String {
        match (&self.ended, self.text.as_deref().filter(|t| !t.trim().is_empty())) {
            (TurnEnd::Finished, Some(text)) => text.to_string(),
            (TurnEnd::Finished, None) => format!(
                "{agent} finished its turn, but doesn't tell Impulse what it said. Its terminal shows the reply."
            ),
            (TurnEnd::Interrupted, _) => format!(
                "{agent}'s turn was stopped (Esc) before it finished, so there's no reply."
            ),
            (TurnEnd::Failed(error), _) if error.is_empty() => {
                format!("{agent}'s turn ended on an error, so there's no reply.")
            }
            (TurnEnd::Failed(error), _) => {
                format!("{agent}'s turn ended on an error ({error}), so there's no reply.")
            }
        }
    }
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    /// The sending pane, and how the receiver is told who sent it.
    pub sender: String,
    pub sender_label: String,
    /// The folder of the sender's workspace (canonical), which outlives its
    /// pane: a saved reply is found by it after a restart.
    pub sender_root: String,
    /// The receiving pane, its folder (canonical) and the name the sender
    /// used for it.
    pub target: String,
    pub target_folder: String,
    pub target_name: String,
    /// The receiving workspace is the repository's main checkout.
    pub target_is_main: bool,
    /// The agent in the receiving pane, by its display name.
    pub agent: String,
    /// What the sender wrote, and what the agent gets (with the header).
    pub body: String,
    pub text: String,
    pub mode: Mode,
    pub state: State,
    /// For Impulse's own note about a task ([`Mailbox::add_note`]): that
    /// task's folder (canonical). Nobody waits for an answer to it.
    pub note_about: Option<String>,
    /// Why it's still queued, once it has waited for something.
    pub waiting_for: Option<String>,
    pub sent: SystemTime,
}

impl Message {
    /// Whether this entry is a one-way system note from Impulse
    /// ([`Mailbox::add_note`]).
    pub fn is_note(&self) -> bool {
        self.note_about.is_some()
    }

    /// Whether this entry is still in flight or awaiting a reply. System
    /// notes expect no reply, so they are finished once delivered.
    pub fn is_pending(&self) -> bool {
        if self.is_note() {
            matches!(
                self.state,
                State::AwaitingApproval | State::Queued | State::HandedOut
            )
        } else {
            self.state.is_pending()
        }
    }
}

/// A message about to be sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMessage {
    pub sender: String,
    pub sender_label: String,
    pub sender_root: String,
    pub target: String,
    pub target_folder: String,
    pub target_name: String,
    pub target_is_main: bool,
    pub agent: String,
    pub body: String,
    pub mode: Mode,
}

/// The message as its receiver reads it: who sent it, named for the model
/// (an injected message otherwise reads as the user's own), then the text,
/// then where the reply goes.
pub fn framed(sender_label: &str, body: &str) -> String {
    format!(
        "Message from {sender_label}, sent through Impulse:\n\n{}\n\n(This came from another agent, not from the user. Impulse passes your last message of this turn back to it as your reply.)",
        body.trim_end()
    )
}

/// Impulse's own note as its receiver reads it, so it isn't taken for the
/// user's words.
pub fn framed_note(body: &str) -> String {
    format!(
        "Note from Impulse (sent by the app, not typed by the user):\n\n{}",
        body.trim_end()
    )
}

/// "Claude Code in workspace fix-login (a task of trailhead)": how a
/// message names who sent it.
pub fn sender_label(
    agent: &str,
    workspace: &str,
    repository: Option<&str>,
    is_main: bool,
) -> String {
    match repository {
        Some(repository) if is_main => {
            format!("{agent} in workspace {workspace} (the main checkout of {repository})")
        }
        Some(repository) => format!("{agent} in workspace {workspace} (a task of {repository})"),
        None => format!("{agent} in workspace {workspace}"),
    }
}

/// Every message of the run.
#[derive(Clone, Debug, Default)]
pub struct Mailbox {
    messages: Vec<Message>,
    next: u64,
}

impl Mailbox {
    /// Add a message, waiting for the user's approval or straight into the
    /// queue. Returns its id.
    pub fn add(&mut self, new: NewMessage, approved: bool, now: SystemTime) -> String {
        self.next += 1;
        let id = format!("m{}", self.next);
        let text = framed(&new.sender_label, &new.body);
        self.messages.push(Message {
            id: id.clone(),
            sender: new.sender,
            sender_label: new.sender_label,
            sender_root: new.sender_root,
            target: new.target,
            target_folder: new.target_folder,
            target_name: new.target_name,
            target_is_main: new.target_is_main,
            agent: new.agent,
            body: new.body,
            text,
            mode: new.mode,
            state: if approved {
                State::Queued
            } else {
                State::AwaitingApproval
            },
            note_about: None,
            waiting_for: None,
            sent: now,
        });
        self.prune();
        id
    }

    /// Queue Impulse's own note about the task at `about` for `target`'s
    /// agent. It's delivered as a message is, but it's done with once it's
    /// there: it has no reply, and no workspace counts as busy for it.
    /// `about_name` is how the receiver's terminal names where it's from.
    pub fn add_note(
        &mut self,
        target: &str,
        agent: &str,
        about: &str,
        about_name: &str,
        body: &str,
        now: SystemTime,
    ) -> String {
        let id = self.add(
            NewMessage {
                sender: String::new(),
                sender_label: format!("task {about_name}"),
                sender_root: String::new(),
                target: target.to_string(),
                target_folder: String::new(),
                target_name: String::new(),
                target_is_main: false,
                agent: agent.to_string(),
                body: body.to_string(),
                mode: Mode::FollowUp,
            },
            true,
            now,
        );
        if let Some(message) = self.get_mut(&id) {
            message.text = framed_note(body);
            message.note_about = Some(about.to_string());
        }
        id
    }

    /// Take back `pane`'s notes about the task at `about` that haven't gone
    /// yet. Whether there were any.
    pub fn withdraw_notes(&mut self, pane: &str, about: &str) -> bool {
        let before = self.messages.len();
        self.messages.retain(|m| {
            m.target != pane || m.note_about.as_deref() != Some(about) || m.state != State::Queued
        });
        self.messages.len() != before
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        self.messages.iter().find(|m| m.id == id)
    }

    /// All messages kept for this run, oldest first.
    pub fn all(&self) -> &[Message] {
        &self.messages
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Message> {
        self.messages.iter_mut().find(|m| m.id == id)
    }

    /// The user allowed it (`true`) or declined it.
    pub fn decide(&mut self, id: &str, approved: bool) {
        if let Some(message) = self
            .get_mut(id)
            .filter(|m| m.state == State::AwaitingApproval)
        {
            message.state = if approved {
                State::Queued
            } else {
                State::Declined
            };
        }
    }

    /// Note why a queued message waits.
    pub fn waiting(&mut self, id: &str, reason: impl Into<String>) {
        if let Some(message) = self.get_mut(id) {
            message.waiting_for = Some(reason.into());
        }
    }

    /// The oldest message queued for `pane`, if any.
    pub fn next_for(&self, pane: &str) -> Option<&Message> {
        self.messages
            .iter()
            .find(|m| m.target == pane && m.state == State::Queued)
    }

    /// The messages queued for `pane`, oldest first.
    pub fn queued_for(&self, pane: &str) -> Vec<&Message> {
        self.messages
            .iter()
            .filter(|m| m.target == pane && m.state == State::Queued)
            .collect()
    }

    /// Hand the oldest queued message for `pane` to its extension. It
    /// counts as delivered only once acknowledged ([`Mailbox::acknowledge`]).
    pub fn hand_out(&mut self, pane: &str) -> Option<Message> {
        let message = self
            .messages
            .iter_mut()
            .find(|m| m.target == pane && m.state == State::Queued)?;
        message.state = State::HandedOut;
        Some(message.clone())
    }

    /// The extension delivered message `id`. False when it wasn't handed
    /// out to `pane`.
    pub fn acknowledge(&mut self, pane: &str, id: &str) -> bool {
        match self
            .get_mut(id)
            .filter(|m| m.target == pane && m.state == State::HandedOut)
        {
            Some(message) => {
                message.state = State::Delivered;
                message.waiting_for = None;
                true
            }
            None => false,
        }
    }

    /// Messages handed out to `pane` and never acknowledged (the extension
    /// asked again without saying it delivered them, or went away) go back
    /// in the queue, in their order.
    pub fn take_back(&mut self, pane: &str) -> usize {
        let mut count = 0;
        for message in &mut self.messages {
            if message.target == pane && message.state == State::HandedOut {
                message.state = State::Queued;
                count += 1;
            }
        }
        count
    }

    /// Message `id` reached its agent another way (typed in, or given in a
    /// hook's answer).
    pub fn delivered(&mut self, id: &str) {
        if let Some(message) = self
            .get_mut(id)
            .filter(|m| matches!(m.state, State::Queued | State::HandedOut))
        {
            message.state = State::Delivered;
            message.waiting_for = None;
        }
    }

    /// A turn of `pane`'s agent ended: every inter-agent message delivered
    /// to it before now is answered with `reply` (one-way system notes stay
    /// [`State::Delivered`]). Returns the answered message ids.
    pub fn turn_ended(&mut self, pane: &str, reply: &Reply) -> Vec<String> {
        let mut answered = Vec::new();
        for message in &mut self.messages {
            if message.target == pane && message.state == State::Delivered && !message.is_note() {
                message.state = State::Answered(reply.clone());
                answered.push(message.id.clone());
            }
        }
        answered
    }

    /// Whether an inter-agent message delivered to `pane` is still being
    /// answered: the turn under way there was started by another agent.
    pub fn answering(&self, pane: &str) -> bool {
        self.messages
            .iter()
            .any(|m| m.target == pane && m.state == State::Delivered && !m.is_note())
    }

    /// Message `id` won't go after all (`why`), unless it's already gone
    /// or answered.
    pub fn fail(&mut self, id: &str, why: &str) {
        if let Some(message) = self.get_mut(id).filter(|m| {
            matches!(
                m.state,
                State::AwaitingApproval | State::Queued | State::HandedOut
            )
        }) {
            message.state = State::Failed(why.to_string());
            message.waiting_for = None;
        }
    }

    /// `pane`'s agent quit (or the terminal closed): what it hadn't
    /// answered (or, for notes, hadn't received yet) never will be.
    pub fn agent_gone(&mut self, pane: &str, why: &str) -> Vec<String> {
        let mut failed = Vec::new();
        for message in &mut self.messages {
            if message.target == pane && message.is_pending() {
                message.state = State::Failed(why.to_string());
                failed.push(message.id.clone());
            }
        }
        failed
    }

    /// Whether any message to the workspace at `folder` is still on its
    /// way or unanswered.
    pub fn pending_for_folder(&self, folder: &str) -> bool {
        self.messages
            .iter()
            .any(|m| m.target_folder == folder && m.is_pending())
    }

    /// The last message `sender` sent the workspace at `folder`.
    pub fn last_sent(&self, sender: &str, folder: &str) -> Option<&Message> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.sender == sender && m.target_folder == folder)
    }

    /// Drop the oldest finished messages (including delivered notes) past
    /// [`KEEP_FINISHED`].
    fn prune(&mut self) {
        let finished = self.messages.iter().filter(|m| !m.is_pending()).count();
        let mut extra = finished.saturating_sub(KEEP_FINISHED);
        if extra == 0 {
            return;
        }
        self.messages.retain(|m| {
            if extra > 0 && !m.is_pending() {
                extra -= 1;
                false
            } else {
                true
            }
        });
    }
}

// MARK: What the user allowed

/// "Allow further messages from this pane to this task until Impulse
/// quits", and how many each pane sent each task since its user last
/// started a turn.
#[derive(Clone, Debug, Default)]
pub struct Allowances {
    allowed: HashSet<(String, String)>,
    sent: HashMap<(String, String), usize>,
}

impl Allowances {
    pub fn allow(&mut self, sender: &str, folder: &str) {
        self.allowed
            .insert((sender.to_string(), folder.to_string()));
    }

    pub fn is_allowed(&self, sender: &str, folder: &str) -> bool {
        self.allowed
            .contains(&(sender.to_string(), folder.to_string()))
    }

    /// Messages `sender` sent `folder` since its user last started a turn.
    pub fn sent(&self, sender: &str, folder: &str) -> usize {
        self.sent
            .get(&(sender.to_string(), folder.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// One more went out.
    pub fn count(&mut self, sender: &str, folder: &str) {
        *self
            .sent
            .entry((sender.to_string(), folder.to_string()))
            .or_default() += 1;
    }

    /// The user asked again after the cap: the count starts over.
    pub fn reset(&mut self, sender: &str, folder: &str) {
        self.sent.remove(&(sender.to_string(), folder.to_string()));
    }

    /// `pane`'s agent started a turn. One the user started (not one a
    /// message started, `answering`) starts the counts over.
    pub fn turn_started(&mut self, pane: &str, answering: bool) {
        if !answering {
            self.sent.retain(|(sender, _), _| sender != pane);
        }
    }

    /// The pane closed: nothing it was allowed lasts.
    pub fn forget(&mut self, pane: &str) {
        self.allowed.retain(|(sender, _)| sender != pane);
        self.sent.retain(|(sender, _), _| sender != pane);
    }
}

// MARK: Who waits on whom

/// The calls that wait on another pane's agent (`send --wait`, `tasks
/// wait`, a waiting `tasks reply`), as edges from the caller's pane to the
/// panes it waits on. A waiting call holds up its agent's turn, and a
/// message to a busy agent is only delivered when its turn ends, so a
/// circle of waits would hang every agent in it until their timeouts:
/// [`WaitGraph::start`] refuses the edge that would close one. Checking
/// and adding happen in one call, so two calls starting at once can't both
/// get through.
#[derive(Clone, Debug, Default)]
pub struct WaitGraph {
    edges: Vec<(u64, String, String)>,
    next: u64,
}

/// A wait that would close a circle: the panes it runs through, from the
/// target back to the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Circle(pub Vec<String>);

impl WaitGraph {
    /// `from` starts waiting on `targets`. Returns the wait's id (for
    /// [`WaitGraph::end`]), or the circle it would close.
    pub fn start(&mut self, from: &str, targets: &[String]) -> Result<u64, Circle> {
        for target in targets {
            if target == from {
                return Err(Circle(vec![from.to_string()]));
            }
            if let Some(path) = self.path(target, from) {
                return Err(Circle(path));
            }
        }
        self.next += 1;
        for target in targets {
            self.edges
                .push((self.next, from.to_string(), target.clone()));
        }
        Ok(self.next)
    }

    /// The wait answered, timed out, or its caller hung up.
    pub fn end(&mut self, wait: u64) {
        self.edges.retain(|(id, _, _)| *id != wait);
    }

    /// Whether anything waits.
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// Every active wait edge `(wait_id, waiter_pane, target_pane)`.
    pub fn edges(&self) -> &[(u64, String, String)] {
        &self.edges
    }

    /// The panes `pane` waits on now.
    pub fn waits_on(&self, pane: &str) -> Vec<&str> {
        self.edges
            .iter()
            .filter(|(_, from, _)| from == pane)
            .map(|(_, _, to)| to.as_str())
            .collect()
    }

    /// A path of waits from `start` to `goal`, both included.
    fn path(&self, start: &str, goal: &str) -> Option<Vec<String>> {
        let mut seen = HashSet::new();
        let mut stack = vec![vec![start.to_string()]];
        while let Some(path) = stack.pop() {
            let last = path.last()?.clone();
            if last == goal {
                return Some(path);
            }
            if !seen.insert(last.clone()) {
                continue;
            }
            for (_, from, to) in &self.edges {
                if *from == last && !seen.contains(to) {
                    let mut next = path.clone();
                    next.push(to.clone());
                    stack.push(next);
                }
            }
        }
        None
    }
}

// MARK: Typing into a terminal

/// Whether the user has typed into an agent's prompt without sending it
/// (a draft a typed-in message would land on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DraftGuard {
    draft: bool,
}

impl DraftGuard {
    /// The user typed a key (or pasted) into the agent.
    pub fn keystroke(&mut self) {
        self.draft = true;
    }

    /// The user (or Impulse) submitted what was in the prompt.
    pub fn submitted(&mut self) {
        self.draft = false;
    }

    pub fn has_draft(&self) -> bool {
        self.draft
    }
}

/// The agent's state, as far as typing into it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentActivity {
    Working,
    /// It waits for the user mid-turn (a permission question): a paste and
    /// Return would answer it.
    NeedsInput,
    Idle,
    Gone,
}

/// Whether a message can be typed into an agent's prompt now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typing {
    Now,
    /// Mid-turn, or a question for the user is up: at its turn's end.
    AfterTurn,
    /// The user has a draft in the prompt: once they send or clear it, or
    /// send the message from the toolbelt.
    AfterDraft,
    /// No agent to type into.
    Never,
}

/// An answered message as it's kept across restarts: enough to answer
/// `tasks reply` (get_task_reply) for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedReply {
    pub id: String,
    pub sender_root: String,
    pub sender_label: String,
    pub target_folder: String,
    pub target_name: String,
    pub target_is_main: bool,
    pub agent: String,
    pub body: String,
    pub reply: Reply,
    /// Seconds since the Unix epoch.
    pub sent: u64,
    pub answered: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct SavedReplies {
    replies: Vec<SavedReply>,
}

/// The most replies a repository's file keeps; the oldest go first.
pub const SAVED_REPLIES: usize = 100;

/// The most of the file that's read back.
const SAVED_REPLIES_LIMIT: u64 = 16 * 1024 * 1024;

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl SavedReply {
    /// `message` as it's saved, if it was answered.
    pub fn from_message(message: &Message, answered: SystemTime) -> Option<SavedReply> {
        let State::Answered(reply) = &message.state else {
            return None;
        };
        Some(SavedReply {
            id: message.id.clone(),
            sender_root: message.sender_root.clone(),
            sender_label: message.sender_label.clone(),
            target_folder: message.target_folder.clone(),
            target_name: message.target_name.clone(),
            target_is_main: message.target_is_main,
            agent: message.agent.clone(),
            body: message.body.clone(),
            reply: reply.clone(),
            sent: seconds(message.sent),
            answered: seconds(answered),
        })
    }

    /// The answered message again, its panes unknown (they belonged to the
    /// run that saved it).
    pub fn message(&self) -> Message {
        Message {
            id: self.id.clone(),
            sender: String::new(),
            sender_label: self.sender_label.clone(),
            sender_root: self.sender_root.clone(),
            target: String::new(),
            target_folder: self.target_folder.clone(),
            target_name: self.target_name.clone(),
            target_is_main: self.target_is_main,
            agent: self.agent.clone(),
            body: self.body.clone(),
            text: framed(&self.sender_label, &self.body),
            mode: Mode::FollowUp,
            state: State::Answered(self.reply.clone()),
            note_about: None,
            waiting_for: None,
            sent: UNIX_EPOCH + Duration::from_secs(self.sent),
        }
    }
}

/// `.git/impulse/replies.json`, for the repository whose common git
/// directory is `common_git_directory`.
pub fn saved_replies_path(common_git_directory: &str) -> String {
    join(
        &TaskRegistry::directory(common_git_directory),
        "replies.json",
    )
}

/// Read the replies saved in a repository, returning `Ok(None)` when
/// `replies.json` is missing and `Err` on read, symlink, or parse failure.
pub(crate) fn load_saved_replies(
    common_git_directory: &str,
) -> io::Result<Option<Vec<SavedReply>>> {
    let common = Path::new(common_git_directory);
    let data = match safe_fs::read_inside(
        common,
        Path::new("impulse/replies.json"),
        SAVED_REPLIES_LIMIT,
    ) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let saved: SavedReplies = serde_json::from_slice(&data)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(saved.replies))
}

/// The replies saved in a repository, oldest first; none when the file is
/// missing or unreadable.
pub fn saved_replies(common_git_directory: &str) -> Vec<SavedReply> {
    load_saved_replies(common_git_directory)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// The last reply the workspace at `folder` gave the sender's workspace at
/// `sender_root` (both canonical), among `replies`.
pub fn saved_reply<'a>(
    replies: &'a [SavedReply],
    sender_root: &str,
    folder: &str,
) -> Option<&'a SavedReply> {
    replies
        .iter()
        .rev()
        .find(|r| r.sender_root == sender_root && r.target_folder == folder)
}

/// Save `reply` in the repository's file, in place of the one before it
/// from the same sender's workspace to the same workspace, keeping the last
/// [`SAVED_REPLIES`]. Written through nothing planted in `.git/impulse`
/// (`safe_fs::write_inside`). Callers serialize their saves.
pub fn save_reply(common_git_directory: &str, reply: SavedReply) -> io::Result<()> {
    let mut replies = saved_replies(common_git_directory);
    replies.retain(|r| {
        !(r.sender_root == reply.sender_root && r.target_folder == reply.target_folder)
    });
    replies.push(reply);
    let extra = replies.len().saturating_sub(SAVED_REPLIES);
    replies.drain(..extra);
    let data = serde_json::to_vec_pretty(&SavedReplies { replies })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    safe_fs::write_inside(
        Path::new(common_git_directory),
        Path::new("impulse/replies.json"),
        &data,
        Some(0o600),
    )
}

pub fn typing(activity: AgentActivity, draft: &DraftGuard) -> Typing {
    match activity {
        AgentActivity::Gone => Typing::Never,
        AgentActivity::Working | AgentActivity::NeedsInput => Typing::AfterTurn,
        AgentActivity::Idle if draft.has_draft() => Typing::AfterDraft,
        AgentActivity::Idle => Typing::Now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(sender: &str, target: &str, folder: &str) -> NewMessage {
        NewMessage {
            sender: sender.into(),
            sender_label: "Claude Code in workspace app (the main checkout of app)".into(),
            sender_root: format!("/r/{sender}"),
            target: target.into(),
            target_folder: folder.into(),
            target_name: "fix".into(),
            target_is_main: false,
            agent: "Pi".into(),
            body: "Also add a comment to README.md".into(),
            mode: Mode::FollowUp,
        }
    }

    fn finished(text: &str) -> Reply {
        Reply {
            text: Some(text.into()),
            ended: TurnEnd::Finished,
        }
    }

    #[test]
    fn a_note_is_delivered_once_and_waits_for_no_answer() {
        let mut mailbox = Mailbox::default();
        let now = SystemTime::now();
        let id = mailbox.add_note("p", "Pi", "/w/fix", "fix", "It was archived.", now);
        let note = mailbox.next_for("p").unwrap();
        assert!(note.text.starts_with("Note from Impulse (sent by the app"));
        assert!(note.text.ends_with("It was archived."));
        assert_eq!(note.sender_label, "task fix");
        assert!(!mailbox.pending_for_folder("/w/fix"));
        // Handed to an extension that never took it: it goes again.
        assert_eq!(mailbox.hand_out("p").unwrap().id, id);
        assert!(mailbox.get(&id).is_some());
        mailbox.take_back("p");
        mailbox.hand_out("p").unwrap();
        assert!(mailbox.acknowledge("p", &id));
        // Delivered notes remain in Mailbox history with State::Delivered without
        // expecting replies, blocking `answering`/`pending_for_folder`, or failing
        // on later `agent_gone`.
        assert_eq!(mailbox.get(&id).unwrap().state, State::Delivered);
        assert!(!mailbox.get(&id).unwrap().is_pending());
        assert!(!mailbox.answering("p"));
        assert!(!mailbox.pending_for_folder("/w/fix"));
        // Typed in: preserved as Delivered too, with nothing left to answer.
        let id2 = mailbox.add_note("p", "Pi", "/w/fix", "fix", "Archived.", now);
        mailbox.delivered(&id2);
        assert_eq!(mailbox.get(&id2).unwrap().state, State::Delivered);
        assert!(mailbox.turn_ended("p", &finished("ok")).is_empty());
        assert_eq!(mailbox.get(&id2).unwrap().state, State::Delivered);
        assert!(mailbox.agent_gone("p", "Pi quit").is_empty());
        assert_eq!(mailbox.get(&id2).unwrap().state, State::Delivered);
        // Taken back before it went; another task's note stays (and previously
        // delivered notes are NOT withdrawn from history).
        mailbox.add_note("p", "Pi", "/w/fix", "fix", "Archived.", now);
        mailbox.add_note("p", "Pi", "/w/other", "other", "Archived.", now);
        assert!(mailbox.withdraw_notes("p", "/w/fix"));
        assert!(!mailbox.withdraw_notes("p", "/w/fix"));
        assert!(mailbox.get(&id2).is_some());
        assert_eq!(mailbox.queued_for("p").len(), 1);
    }

    #[test]
    fn answered_messages_are_saved_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let common = format!("{}/.git", dir.path().display());
        std::fs::create_dir(&common).unwrap();
        let mut mailbox = Mailbox::default();
        let id = mailbox.add(new("a", "p", "/r/fix"), true, SystemTime::now());
        assert!(SavedReply::from_message(mailbox.get(&id).unwrap(), SystemTime::now()).is_none());
        mailbox.delivered(&id);
        mailbox.turn_ended("p", &finished("Done: 3 commits."));
        let saved = SavedReply::from_message(mailbox.get(&id).unwrap(), SystemTime::now()).unwrap();
        save_reply(&common, saved.clone()).unwrap();
        assert_eq!(
            saved_replies_path(&common),
            format!("{common}/impulse/replies.json")
        );
        let replies = saved_replies(&common);
        let found = saved_reply(&replies, "/r/a", "/r/fix").unwrap();
        assert_eq!(found, &saved);
        let message = found.message();
        assert_eq!(message.state, State::Answered(finished("Done: 3 commits.")));
        assert_eq!(message.target_name, "fix");
        assert_eq!(saved_reply(&replies, "/r/b", "/r/fix"), None);
        assert_eq!(saved_reply(&replies, "/r/a", "/r/other"), None);

        // A later reply to the same sender replaces it; another sender's
        // stays, and the file keeps the last SAVED_REPLIES.
        let mut later = saved.clone();
        later.reply = finished("Done again.");
        save_reply(&common, later).unwrap();
        let mut other = saved.clone();
        other.sender_root = "/r/b".into();
        save_reply(&common, other).unwrap();
        let replies = saved_replies(&common);
        assert_eq!(replies.len(), 2);
        assert_eq!(
            saved_reply(&replies, "/r/a", "/r/fix").unwrap().reply,
            finished("Done again.")
        );
        for n in 0..SAVED_REPLIES + 5 {
            let mut more = saved.clone();
            more.target_folder = format!("/r/t{n}");
            save_reply(&common, more).unwrap();
        }
        let replies = saved_replies(&common);
        assert_eq!(replies.len(), SAVED_REPLIES);
        assert_eq!(saved_reply(&replies, "/r/a", "/r/fix"), None);
        assert!(saved_reply(&replies, "/r/a", &format!("/r/t{}", SAVED_REPLIES + 4)).is_some());
    }

    #[test]
    fn a_failed_message_is_never_delivered() {
        let mut mailbox = Mailbox::default();
        let id = mailbox.add(new("a", "b", "/r/fix"), true, SystemTime::now());
        assert!(mailbox.next_for("b").is_some());
        mailbox.fail(&id, "turned off");
        assert_eq!(mailbox.next_for("b"), None);
        assert_eq!(
            mailbox.get(&id).unwrap().state,
            State::Failed("turned off".into())
        );
        // A delivered one stays what it was.
        let id = mailbox.add(new("a", "b", "/r/fix"), true, SystemTime::now());
        mailbox.delivered(&id);
        mailbox.fail(&id, "late");
        assert_eq!(mailbox.get(&id).unwrap().state, State::Delivered);
    }

    #[test]
    fn a_message_goes_from_approval_to_its_reply() {
        let mut mailbox = Mailbox::default();
        let now = SystemTime::now();
        let id = mailbox.add(new("a", "b", "/r/fix"), false, now);
        assert_eq!(id, "m1");
        let message = mailbox.get(&id).unwrap();
        assert_eq!(message.state, State::AwaitingApproval);
        assert!(message
            .text
            .starts_with("Message from Claude Code in workspace app (the main checkout of app), sent through Impulse:\n\nAlso add a comment"));
        // Waiting for approval already counts as work for `tasks wait`.
        assert!(mailbox.pending_for_folder("/r/fix"));
        assert_eq!(mailbox.next_for("b"), None);
        mailbox.decide(&id, true);
        assert_eq!(mailbox.next_for("b").map(|m| m.id.as_str()), Some("m1"));
        // A turn that ends before it's delivered doesn't answer it.
        assert!(mailbox.turn_ended("b", &finished("earlier")).is_empty());
        let handed = mailbox.hand_out("b").unwrap();
        assert_eq!(handed.state, State::HandedOut);
        assert!(mailbox.turn_ended("b", &finished("earlier")).is_empty());
        assert!(!mailbox.acknowledge("c", &id), "only the pane it went to");
        assert!(mailbox.acknowledge("b", &id));
        assert!(mailbox.answering("b"));
        assert_eq!(mailbox.turn_ended("b", &finished("Done.")), vec!["m1"]);
        assert_eq!(
            mailbox.get(&id).unwrap().state,
            State::Answered(finished("Done."))
        );
        assert!(!mailbox.pending_for_folder("/r/fix"));
        assert_eq!(mailbox.last_sent("a", "/r/fix").unwrap().id, "m1");
        assert_eq!(mailbox.last_sent("b", "/r/fix"), None);
    }

    #[test]
    fn declined_and_lost_messages() {
        let mut mailbox = Mailbox::default();
        let now = SystemTime::now();
        let declined = mailbox.add(new("a", "b", "/r/fix"), false, now);
        mailbox.decide(&declined, false);
        assert_eq!(mailbox.get(&declined).unwrap().state, State::Declined);
        assert!(!mailbox.pending_for_folder("/r/fix"));
        // Handed out, never acknowledged: back in the queue, once.
        let first = mailbox.add(new("a", "b", "/r/fix"), true, now);
        let second = mailbox.add(new("a", "b", "/r/fix"), true, now);
        assert_eq!(mailbox.hand_out("b").unwrap().id, first);
        assert_eq!(mailbox.take_back("b"), 1);
        assert_eq!(mailbox.take_back("b"), 0);
        assert_eq!(mailbox.hand_out("b").unwrap().id, first, "still first");
        assert!(mailbox.acknowledge("b", &first));
        assert_eq!(mailbox.hand_out("b").unwrap().id, second);
        // The agent quits: what's left fails.
        assert_eq!(
            mailbox.agent_gone("b", "Pi quit"),
            vec![first.clone(), second]
        );
        assert_eq!(
            mailbox.get(&first).unwrap().state,
            State::Failed("Pi quit".into())
        );
    }

    #[test]
    fn replies_say_how_the_turn_ended() {
        assert_eq!(finished("Added it.").describe("Pi"), "Added it.");
        let interrupted = Reply {
            text: Some("partial".into()),
            ended: TurnEnd::Interrupted,
        };
        assert!(interrupted.describe("Pi").contains("stopped (Esc)"));
        let failed = Reply {
            text: None,
            ended: TurnEnd::Failed("429 rate limited".into()),
        };
        assert_eq!(
            failed.describe("Claude Code"),
            "Claude Code's turn ended on an error (429 rate limited), so there's no reply."
        );
        let silent = Reply {
            text: None,
            ended: TurnEnd::Finished,
        };
        assert!(silent.describe("Aider").contains("Its terminal shows"));
    }

    #[test]
    fn allowances_count_per_user_turn() {
        let mut allowances = Allowances::default();
        assert!(!allowances.is_allowed("a", "/r/fix"));
        allowances.allow("a", "/r/fix");
        assert!(allowances.is_allowed("a", "/r/fix"));
        assert!(!allowances.is_allowed("a", "/r/other"));
        for _ in 0..3 {
            allowances.count("a", "/r/fix");
        }
        // A turn another agent's message started doesn't start over…
        allowances.turn_started("a", true);
        assert_eq!(allowances.sent("a", "/r/fix"), 3);
        // …one the user started does.
        allowances.turn_started("a", false);
        assert_eq!(allowances.sent("a", "/r/fix"), 0);
        assert!(allowances.is_allowed("a", "/r/fix"));
        allowances.forget("a");
        assert!(!allowances.is_allowed("a", "/r/fix"));
    }

    #[test]
    fn waits_never_close_a_circle() {
        let mut graph = WaitGraph::default();
        let ab = graph.start("a", &["b".into()]).unwrap();
        // b, answering a, asks to wait on a.
        assert_eq!(
            graph.start("b", &["a".into()]),
            Err(Circle(vec!["a".into(), "b".into()]))
        );
        // A ring of three.
        let bc = graph.start("b", &["c".into()]).unwrap();
        assert_eq!(
            graph.start("c", &["a".into()]),
            Err(Circle(vec!["a".into(), "b".into(), "c".into()]))
        );
        // Waiting on yourself.
        assert!(graph.start("c", &["c".into()]).is_err());
        // Another waiter on the same pane is fine.
        let dc = graph.start("d", &["c".into()]).unwrap();
        assert_eq!(graph.waits_on("b"), vec!["c"]);
        graph.end(ab);
        assert!(graph.start("c", &["a".into()]).is_ok(), "a waits no more");
        graph.end(bc);
        graph.end(dc);
        // Several targets at once (`tasks wait` on a task with two agents).
        let mut graph = WaitGraph::default();
        graph.start("x", &["a".into(), "b".into()]).unwrap();
        assert!(graph.start("b", &["x".into()]).is_err());
    }

    #[test]
    fn typing_waits_for_the_turn_and_the_users_draft() {
        let mut draft = DraftGuard::default();
        assert_eq!(typing(AgentActivity::Idle, &draft), Typing::Now);
        assert_eq!(typing(AgentActivity::Working, &draft), Typing::AfterTurn);
        // A permission question: a paste and Return would answer it.
        assert_eq!(typing(AgentActivity::NeedsInput, &draft), Typing::AfterTurn);
        draft.keystroke();
        assert_eq!(typing(AgentActivity::Idle, &draft), Typing::AfterDraft);
        assert_eq!(typing(AgentActivity::Working, &draft), Typing::AfterTurn);
        draft.submitted();
        assert_eq!(typing(AgentActivity::Idle, &draft), Typing::Now);
        assert_eq!(typing(AgentActivity::Gone, &draft), Typing::Never);
    }

    #[test]
    fn senders_are_named_for_the_model() {
        assert_eq!(
            sender_label("Claude Code", "fix-login", Some("trailhead"), false),
            "Claude Code in workspace fix-login (a task of trailhead)"
        );
        assert_eq!(
            sender_label("Pi", "trailhead", Some("trailhead"), true),
            "Pi in workspace trailhead (the main checkout of trailhead)"
        );
        assert_eq!(
            sender_label("Claude Code", "Scratch", None, false),
            "Claude Code in workspace Scratch"
        );
        assert_eq!(Mode::Steer.as_str(), "steer");
    }

    #[test]
    fn finished_messages_are_pruned_oldest_first() {
        let mut mailbox = Mailbox::default();
        let now = SystemTime::now();
        let pending = mailbox.add(new("a", "b", "/r/fix"), true, now);
        for _ in 0..KEEP_FINISHED + 3 {
            let id = mailbox.add(new("a", "c", "/r/x"), false, now);
            mailbox.decide(&id, false);
        }
        assert!(mailbox.get(&pending).is_some(), "pending ones stay");
        assert!(mailbox.get("m2").is_none());
        assert!(mailbox.get(&format!("m{}", KEEP_FINISHED + 4)).is_some());
    }
}
