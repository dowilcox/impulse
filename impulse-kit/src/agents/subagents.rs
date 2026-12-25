//! The subagents an agent runs (Claude Code's Agent tool), from its hooks:
//! each one's type, what it was asked to do, the worktree it works in when
//! it has its own, whether it's still running and what it reported. And
//! who last edited each file, so agents changing one file in one checkout
//! at the same time can be told: before the edit (PreToolUse), which stops
//! it once so the agent reads the file again, or after it.
//!
//! The hooks arrive in this order for each Agent call: PreToolUse (with
//! the call's description), SubagentStart (with the subagent's id), and
//! PostToolUse (with both), which for a subagent in the background comes
//! right away and for one in the foreground once it's done. A subagent
//! with its own worktree may start only after its PostToolUse, once the
//! worktree is made. A Stop lists the subagents still running in the
//! background, and each one that finishes there is reported to the agent
//! in a turn of its own (a UserPromptSubmit with its task-notification).
//! That turn begins as soon as the agent is idle, so a report that hasn't
//! come `REPORT_WAIT` after the turn ended, or after the subagent finished
//! if that was later, is taken to have reached the agent some other way.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Subagent types that only read: they don't change a checkout they share.
/// Antigravity's own read-only one is "research".
pub const READ_ONLY_TYPES: [&str; 4] = ["Explore", "Plan", "claude-code-guide", "research"];

/// The folder Claude Code makes a subagent's own worktree in
/// (`isolation: "worktree"`): `<repo>/.claude/worktrees/<name>`.
pub const CLAUDE_WORKTREES: &str = ".claude/worktrees";

/// The longest result kept for a subagent.
const RESULT_LIMIT: usize = 2000;

/// How long a background subagent's report is waited for once the agent's
/// turn has ended and the subagent has finished.
pub const REPORT_WAIT: Duration = Duration::from_secs(60);

/// How long a call that returned before its subagent started waits for
/// that start (a worktree being made); one that never comes is forgotten.
const LAUNCH_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subagent {
    pub id: String,
    /// "general-purpose", "Explore", a custom agent's name.
    pub agent_type: String,
    /// What it was asked to do, in the Agent call's words ("Fix the parser").
    pub description: Option<String>,
    /// Its own worktree, when it has one.
    pub worktree: Option<String>,
    /// Started with its own isolated checkout or folder (for example
    /// Antigravity's `Workspace: "branch"` / `"share"`, or Claude Code's
    /// `isolation` / `cwd`).
    pub isolated: bool,
    pub started: Instant,
    /// When it stopped; `None` while it runs.
    pub finished: Option<Instant>,
    /// Its last message, once it stopped.
    pub result: Option<String>,
    /// The last tool it used that Impulse heard of.
    pub last_tool: Option<String>,
    /// It runs in the background: the agent hears that it finished in a
    /// turn of its own.
    pub background: bool,
    /// That turn began.
    pub reported: bool,
    /// When its report began to be waited for (`REPORT_WAIT`): the end of
    /// the agent's turn it finished in, or its finishing after that.
    pub report_wait_from: Option<Instant>,
}

impl Subagent {
    pub fn is_running(&self) -> bool {
        self.finished.is_none()
    }

    /// It finished in the background, and the agent hasn't been told yet.
    pub fn awaits_report(&self) -> bool {
        self.background && !self.is_running() && !self.reported
    }

    /// Whether it may change the checkout its agent is in.
    pub fn edits_shared_checkout(&self) -> bool {
        !self.isolated && self.worktree.is_none() && !is_read_only(&self.agent_type)
    }

    /// Its description, or its type when the call had none.
    pub fn label(&self) -> String {
        self.description
            .clone()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| self.agent_type.clone())
    }
}

pub fn is_read_only(agent_type: &str) -> bool {
    // Oh My Pi's and opencode's are lowercase ("explore").
    READ_ONLY_TYPES
        .iter()
        .any(|t| t.eq_ignore_ascii_case(agent_type))
}

/// The worktree a subagent works in, from the folder its hooks report:
/// one Claude Code made for it, or `None` for its agent's own folder.
pub fn worktree_of(cwd: &str) -> Option<String> {
    let at = cwd.find(&format!("/{CLAUDE_WORKTREES}/"))?;
    let rest = &cwd[at + CLAUDE_WORKTREES.len() + 2..];
    let name = rest.split('/').next().filter(|n| !n.is_empty())?;
    Some(format!("{}/{CLAUDE_WORKTREES}/{name}", &cwd[..at]))
}

/// Two agents changing the same file of one checkout at the same time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clash {
    /// The agent edited a file its subagent (named), still running, edited
    /// too.
    WithRunningSubagent(String),
    /// A subagent edited a file someone else changed while it was running:
    /// another subagent (named), or `None` for the agent that started it.
    WhileRunning(Option<String>),
}

impl Clash {
    /// What the agent that just edited `file` is told.
    pub fn note(&self, file: &str) -> String {
        match self {
            Clash::WithRunningSubagent(other) => format!(
                "Impulse: your subagent \"{other}\" also edited {file} and is still running in this checkout. Edits made at the same time overwrite each other: let it finish before changing this file again."
            ),
            Clash::WhileRunning(other) => format!(
                "Impulse: {file} was also edited by {} while you were working, in this same checkout. Read the file again before changing it, so neither of you overwrites the other, and mention it when you report back.",
                match other {
                    Some(other) => format!("another subagent (\"{other}\")"),
                    None => "the agent that started you".into(),
                }
            ),
        }
    }

    /// Why the edit of `file` about to be made was stopped (PreToolUse).
    pub fn warning(&self, file: &str) -> String {
        match self {
            Clash::WithRunningSubagent(other) => format!(
                "Impulse: stopped this edit of {file}: your subagent \"{other}\" also edited it and is still running in this checkout, and edits made at the same time overwrite each other. Let it finish first, or read the file again and retry if this edit can't wait."
            ),
            Clash::WhileRunning(other) => format!(
                "Impulse: stopped this edit of {file}: {} changed it while you were working, in this same checkout, so your edit could overwrite theirs. Read the file again, make your edit against what it holds now, and mention it when you report back.",
                match other {
                    Some(other) => format!("another subagent (\"{other}\")"),
                    None => "the agent that started you".into(),
                }
            ),
        }
    }
}

/// Who edited a file: a subagent, by its id, or the agent itself (`None`).
type Editor = Option<String>;

/// An Agent call whose subagent hasn't started yet.
#[derive(Clone, Debug)]
struct Call {
    description: Option<String>,
    agent_type: String,
    /// Its subagent gets a checkout or folder of its own.
    isolated: bool,
    /// Its subagent will work in the agent's checkout: no folder of its
    /// own, and a type that edits.
    shares_checkout: bool,
}

impl Call {
    fn label(&self) -> String {
        self.description
            .clone()
            .unwrap_or_else(|| self.agent_type.clone())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Subagents {
    /// The latest batch: the ones running and the ones that finished since
    /// none were.
    list: Vec<Subagent>,
    /// Agent calls whose subagent hasn't started yet.
    pending: VecDeque<Call>,
    /// Calls that returned before their subagent started (its worktree
    /// being made, or opencode's subagents in the background, which start
    /// once the call returns): its subagent's id, the call, and whether it
    /// runs in the background, and when it returned. In the order they
    /// returned.
    launched_early: Vec<(String, Call, bool, Instant)>,
    /// Each file's last edit in this batch (absolute paths).
    edits: HashMap<String, (Editor, Instant)>,
    /// Edits stopped before they were made, by file and editor: the time
    /// of the other's edit each was stopped over. The retry goes through.
    warned: HashMap<(String, Editor), Instant>,
    /// This batch's agent was told about sharing its checkout.
    told: bool,
    /// When the agent's last turn ended (Stop); `None` while one runs.
    turn_ended: Option<Instant>,
    /// Monotonic counter incremented whenever visible subagent list state
    /// changes (start, stop, tool change, description/worktree update, clear).
    revision: u64,
}

impl Subagents {
    pub fn all(&self) -> &[Subagent] {
        &self.list
    }

    /// Monotonic revision of the subagent list, bumped only when visible
    /// subagent state actually changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn running(&self) -> impl Iterator<Item = &Subagent> {
        self.list.iter().filter(|s| s.is_running())
    }

    pub fn running_count(&self) -> usize {
        self.running().count()
    }

    fn find(&self, id: &str) -> Option<&Subagent> {
        self.list.iter().find(|s| s.id == id)
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut Subagent> {
        self.list.iter_mut().find(|s| s.id == id)
    }

    /// A new session: nothing from the last one carries over.
    pub fn clear(&mut self) {
        let revision = if self.list.is_empty() {
            self.revision
        } else {
            self.revision.wrapping_add(1)
        };
        *self = Self::default();
        self.revision = revision;
    }

    /// A turn began: calls that never started a subagent (denied, or
    /// failed) are forgotten.
    pub fn new_turn(&mut self) {
        self.pending.clear();
        self.turn_ended = None;
    }

    /// The agent's turn ended (Stop): calls that never started a subagent
    /// are forgotten, and reports of subagents finished in the background
    /// are waited for from now.
    pub fn turn_ended(&mut self, now: Instant) {
        self.pending.clear();
        self.forget_early_launches(now);
        self.turn_ended = Some(now);
        for subagent in &mut self.list {
            if subagent.awaits_report() && subagent.report_wait_from.is_none() {
                subagent.report_wait_from = Some(now);
            }
        }
    }

    /// The agent's turn ended while its subagents go on without it
    /// (Antigravity's Stop that isn't fully idle): the running ones, and
    /// those its calls are yet to start, run in the background, and their
    /// reports take the agent another turn.
    pub fn turn_ended_in_background(&mut self, now: Instant) {
        for subagent in &mut self.list {
            if subagent.is_running() {
                subagent.background = true;
            }
        }
        let pending = std::mem::take(&mut self.pending);
        self.turn_ended(now);
        self.pending = pending;
    }

    /// The agent has every finished subagent's result: Antigravity hands
    /// them to its next turn, and its Stop says when nothing is left.
    pub fn all_reported(&mut self) {
        for subagent in &mut self.list {
            if !subagent.is_running() {
                subagent.reported = true;
            }
        }
    }

    /// Calls that returned long ago and whose subagent never started.
    fn forget_early_launches(&mut self, now: Instant) {
        self.launched_early
            .retain(|(.., at)| now.saturating_duration_since(*at) < LAUNCH_WAIT);
    }

    /// When the wait for `subagent`'s report ends; `None` while it isn't
    /// waited for yet (the agent's turn it finished in goes on) or there's
    /// none to wait for. A wait that ran out stays so in later turns.
    fn report_due(subagent: &Subagent) -> Option<Instant> {
        if !subagent.awaits_report() {
            return None;
        }
        Some(subagent.report_wait_from? + REPORT_WAIT)
    }

    /// The agent was told these subagents finished (a turn Claude Code
    /// starts for itself).
    pub fn reported(&mut self, ids: &[&str]) {
        for subagent in &mut self.list {
            if ids.contains(&subagent.id.as_str()) {
                subagent.reported = true;
            }
        }
    }

    /// Subagents that finished in the background but whose report the
    /// agent hasn't had, as of `now`: it takes another turn for each.
    pub fn awaiting_reports(&self, now: Instant) -> usize {
        self.list
            .iter()
            .filter(|s| s.awaits_report())
            .filter(|s| Self::report_due(s).is_none_or(|due| now < due))
            .count()
    }

    /// The next time, after `now`, that a report stops being waited for.
    pub fn report_deadline(&self, now: Instant) -> Option<Instant> {
        self.list
            .iter()
            .filter_map(Self::report_due)
            .filter(|due| *due > now)
            .min()
    }

    /// The agent is about to make an Agent call (PreToolUse), for a
    /// subagent of `agent_type` (`None`: general-purpose) that gets a
    /// folder of its own when `isolated`.
    pub fn launching(
        &mut self,
        description: Option<&str>,
        agent_type: Option<&str>,
        isolated: bool,
    ) {
        let agent_type = agent_type.unwrap_or("general-purpose").to_string();
        self.pending.push_back(Call {
            description: description.map(str::to_string).filter(|d| !d.is_empty()),
            isolated,
            shares_checkout: !isolated && !is_read_only(&agent_type),
            agent_type,
        });
    }

    /// A subagent call failed (PostToolUse with an error) without starting
    /// a subagent: drop the matching pending call so `is_launching()` and
    /// later starts aren't thrown off.
    pub fn launch_failed(&mut self, description: Option<&str>, agent_type: Option<&str>) {
        let description = description.filter(|d| !d.is_empty());
        let agent_type = agent_type.filter(|t| !t.is_empty());
        let pos = self
            .pending
            .iter()
            .position(|c| {
                c.description.as_deref() == description
                    && agent_type.is_none_or(|t| c.agent_type == t)
            })
            .or_else(|| {
                description.and_then(|d| {
                    self.pending
                        .iter()
                        .position(|c| c.description.as_deref() == Some(d))
                })
            })
            .or_else(|| {
                agent_type.and_then(|t| self.pending.iter().position(|c| c.agent_type == t))
            });
        if let Some(at) = pos {
            self.pending.remove(at);
        } else {
            self.pending.pop_front();
        }
    }

    /// Whether an Agent call's subagent is yet to start: Antigravity's
    /// subagents are conversations of their own, told from a new one the
    /// user starts by coming while the agent launches one.
    pub fn is_launching(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The type of subagent the oldest call still to start asked for.
    pub fn launching_type(&self) -> Option<&str> {
        self.pending.front().map(|call| call.agent_type.as_str())
    }

    /// A subagent started (SubagentStart), in `cwd`. One starting with
    /// none running, nor any finished one still to be reported, begins a
    /// new batch.
    pub fn started(&mut self, id: &str, agent_type: &str, cwd: Option<&str>, now: Instant) {
        self.forget_early_launches(now);
        if self.running_count() == 0 && self.awaiting_reports(now) == 0 && self.find(id).is_none() {
            self.list.clear();
            self.edits.clear();
            self.warned.clear();
            self.told = false;
        }
        let early = self
            .launched_early
            .iter()
            .position(|(early, ..)| early == id);
        let (description, isolated, background) =
            match early.map(|at| self.launched_early.remove(at)) {
                Some((_, call, background, _)) => (call.description, call.isolated, background),
                // Starting between the agent's turns, it runs in the
                // background.
                None => match self.pending.pop_front() {
                    Some(call) => (call.description, call.isolated, self.turn_ended.is_some()),
                    None => (None, false, self.turn_ended.is_some()),
                },
            };
        if let Some(existing) = self.find_mut(id) {
            // Resumed (SendMessage to a subagent that finished).
            existing.finished = None;
            existing.result = None;
            existing.reported = false;
            existing.report_wait_from = None;
            existing.started = now;
            self.bump();
            return;
        }
        self.list.push(Subagent {
            id: id.to_string(),
            agent_type: agent_type.to_string(),
            description,
            worktree: cwd.and_then(worktree_of),
            isolated,
            started: now,
            finished: None,
            result: None,
            last_tool: None,
            background,
            reported: false,
            report_wait_from: None,
        });
        self.bump();
    }

    /// The Agent call returned (PostToolUse) with the subagent's id, its
    /// description (for certain) and whether it went on in the background.
    pub fn launched(
        &mut self,
        id: &str,
        description: Option<&str>,
        background: bool,
        now: Instant,
    ) {
        let description = description.filter(|d| !d.is_empty()).map(str::to_string);
        if let Some(subagent) = self.find_mut(id) {
            let mut changed = false;
            if background && !subagent.background {
                subagent.background = true;
                changed = true;
            }
            if description.is_some() && subagent.description != description {
                subagent.description = description;
                changed = true;
            }
            if changed {
                self.bump();
            }
            return;
        }
        // It hasn't started yet: its description is no other's to take.
        let call = match self
            .pending
            .iter()
            .position(|c| c.description == description)
        {
            Some(at) => self.pending.remove(at),
            None => None,
        }
        .unwrap_or(Call {
            description,
            agent_type: String::new(),
            isolated: false,
            // Its call went unseen: nothing known of where it works.
            shares_checkout: false,
        });
        self.launched_early.retain(|(early, ..)| early != id);
        self.forget_early_launches(now);
        self.launched_early
            .push((id.to_string(), call, background, now));
    }

    /// A subagent stopped (SubagentStop), with its last message.
    pub fn stopped(&mut self, id: &str, result: Option<&str>, now: Instant) {
        // Finishing while the agent is between turns, its report is waited
        // for from now.
        let idle = self.turn_ended.is_some();
        if let Some(subagent) = self.find_mut(id) {
            subagent.finished = Some(now);
            if idle {
                subagent.report_wait_from = Some(now);
            }
            subagent.result = result.map(|r| {
                let mut chars = r.trim().chars();
                let mut text: String = chars.by_ref().take(RESULT_LIMIT).collect();
                if chars.next().is_some() {
                    text.push('…');
                }
                text
            });
            self.bump();
        }
    }

    /// A subagent used `tool`.
    pub fn used_tool(&mut self, id: &str, tool: &str) {
        if let Some(subagent) = self.find_mut(id) {
            if subagent.last_tool.as_deref() != Some(tool) {
                subagent.last_tool = Some(tool.to_string());
                self.bump();
            }
        }
    }

    /// A hook of subagent `id` ran in `cwd`: its own worktree, when
    /// SubagentStart didn't name one and `cwd` is in a worktree other than
    /// the one its agent works in (`agent_cwd`).
    pub fn worked_in(&mut self, id: &str, cwd: &str, agent_cwd: &str) {
        let worktree = worktree_of(cwd).filter(|w| worktree_of(agent_cwd).as_ref() != Some(w));
        if worktree.is_some() {
            if let Some(subagent) = self.find_mut(id).filter(|s| s.worktree.is_none()) {
                subagent.worktree = worktree;
                self.bump();
            }
        }
    }

    /// The agent's turn ended (Stop) with these subagents (id, type,
    /// description) still running in the background: any other one that
    /// seems to be running has stopped without saying so.
    pub fn still_running(&mut self, running: &[(String, String, String)], now: Instant) {
        let mut changed = false;
        for subagent in &mut self.list {
            let still = running.iter().any(|(id, _, _)| *id == subagent.id);
            if still && !subagent.background {
                subagent.background = true;
                changed = true;
            }
            if subagent.is_running() && !still {
                subagent.finished = Some(now);
                changed = true;
            }
        }
        for (id, agent_type, description) in running {
            if self.find(id).is_none() {
                self.list.push(Subagent {
                    id: id.clone(),
                    agent_type: agent_type.clone(),
                    description: Some(description.clone()).filter(|d| !d.is_empty()),
                    worktree: None,
                    isolated: false,
                    started: now,
                    finished: None,
                    result: None,
                    last_tool: None,
                    background: true,
                    reported: false,
                    report_wait_from: None,
                });
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
        self.pending.clear();
    }

    /// The running subagents, other than `excluding`, that may change the
    /// agent's checkout, and the Agent calls for more of them whose
    /// subagents haven't started yet (whether or not the call returned),
    /// but the newest `skip_calls`: calls made together reach their
    /// PreToolUse before any of their subagents starts. By label.
    fn shared_checkout_writers(&self, excluding: Option<&str>, skip_calls: usize) -> Vec<String> {
        let calls = self.pending.len().saturating_sub(skip_calls);
        self.running()
            .filter(|s| s.edits_shared_checkout() && Some(s.id.as_str()) != excluding)
            .map(Subagent::label)
            .chain(
                self.launched_early
                    .iter()
                    .filter(|(id, call, ..)| call.shares_checkout && Some(id.as_str()) != excluding)
                    .map(|(_, call, ..)| call.label()),
            )
            .chain(
                self.pending
                    .iter()
                    .take(calls)
                    .filter(|c| c.shares_checkout)
                    .map(Call::label),
            )
            .collect()
    }

    /// What to tell the agent as it makes an Agent call (PreToolUse) that
    /// gives the subagent no folder of its own (`isolated`: its own
    /// worktree or `cwd`), while others that edit run in the same checkout
    /// or are being started beside it. The call is already the newest
    /// pending one (`launching`). Once per batch.
    pub fn launch_note(&mut self, agent_type: Option<&str>, isolated: bool) -> Option<String> {
        self.launch_note_advising(
            agent_type,
            isolated,
            "Give subagents that edit files their own worktree with isolation: \"worktree\" on the Agent call: Impulse lists those worktrees as tasks the user can review and merge.",
        )
    }

    /// `launch_note` for Antigravity, whose subagents get a checkout of
    /// their own by `invoke_subagent`'s `Workspace`.
    pub fn agy_launch_note(&mut self, agent_type: Option<&str>, isolated: bool) -> Option<String> {
        self.launch_note_advising(
            agent_type,
            isolated,
            "Give subagents that edit files a checkout of their own with Workspace: \"branch\" on the invoke_subagent call.",
        )
    }

    fn launch_note_advising(
        &mut self,
        agent_type: Option<&str>,
        isolated: bool,
        advice: &str,
    ) -> Option<String> {
        if isolated || self.told || is_read_only(agent_type.unwrap_or("general-purpose")) {
            return None;
        }
        let others = self.shared_checkout_writers(None, 1);
        if others.is_empty() {
            return None;
        }
        let note = format!(
            "Impulse: this subagent shares the checkout with {} other subagent{} still running ({}). Subagents editing one checkout at the same time can overwrite each other's changes. {advice}",
            others.len(),
            if others.len() == 1 { "" } else { "s" },
            quoted_list(&others),
        );
        self.told = true;
        Some(note)
    }

    /// What to tell the subagent `id` as it starts (SubagentStart), when it
    /// may edit a checkout others are editing too.
    pub fn start_note(&self, id: &str) -> Option<String> {
        if !self.find(id)?.edits_shared_checkout() {
            return None;
        }
        let others = self.shared_checkout_writers(Some(id), 0);
        if others.is_empty() {
            return None;
        }
        Some(format!(
            "Impulse: other subagents are working in this same checkout at the same time ({}). Change only the files your task needs, and read a file again right before editing it: another agent may have changed it.",
            quoted_list(&others)
        ))
    }

    /// `editor` (a subagent's id, or `None` for the agent) is about to edit
    /// `file` (an absolute path, PreToolUse): the clash to stop it for,
    /// once for each edit of someone else's.
    pub fn before_edit(&mut self, editor: Option<&str>, file: &str) -> Option<Clash> {
        let editor: Editor = editor.map(str::to_string);
        let (other, at) = self.edits.get(file)?.clone();
        let key = (file.to_string(), editor.clone());
        if self.warned.get(&key) == Some(&at) {
            return None;
        }
        let clash = self.clash(&editor, other, at)?;
        self.warned.insert(key, at);
        Some(clash)
    }

    /// `editor` (a subagent's id, or `None` for the agent) edited `file`
    /// (an absolute path); the clash it makes, if any. None when the edit
    /// was stopped over it beforehand: the agent knows.
    pub fn edited(&mut self, editor: Option<&str>, file: &str, now: Instant) -> Option<Clash> {
        let editor: Editor = editor.map(str::to_string);
        let (other, at) = self.edits.insert(file.to_string(), (editor.clone(), now))?;
        if self.warned.get(&(file.to_string(), editor.clone())) == Some(&at) {
            return None;
        }
        self.clash(&editor, other, at)
    }

    /// Whether `editor` changing a file `other` last changed at `at` clashes.
    fn clash(&self, editor: &Editor, other: Editor, at: Instant) -> Option<Clash> {
        if other == *editor {
            return None;
        }
        match editor {
            None => {
                let subagent = self.find(other.as_deref()?)?;
                (subagent.is_running() && !subagent.isolated && subagent.worktree.is_none())
                    .then(|| Clash::WithRunningSubagent(subagent.label()))
            }
            Some(id) => {
                // Changed before it started: it read the file as it is.
                if at < self.find(id)?.started {
                    return None;
                }
                let other = match other {
                    Some(other) => Some(self.find(&other)?.label()),
                    None => None,
                };
                Some(Clash::WhileRunning(other))
            }
        }
    }

    /// "3 subagents running" for the agents' rows; `None` when none run.
    pub fn summary(&self) -> Option<String> {
        match self.running_count() {
            0 => None,
            1 => Some("1 subagent running".into()),
            n => Some(format!("{n} subagents running")),
        }
    }
}

/// `"write b", "write c"`.
fn quoted_list(labels: &[String]) -> String {
    labels
        .iter()
        .map(|label| format!("\"{label}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    /// Two subagents started the way Claude Code starts them, from one
    /// message: each call's PreToolUse, then its SubagentStart.
    fn two(start: Instant) -> Subagents {
        let mut list = Subagents::default();
        list.launching(Some("write b"), None, false);
        list.started("b", "general-purpose", Some("/r/app"), start);
        list.launching(Some("write c"), None, false);
        list.started("c", "general-purpose", Some("/r/app"), start);
        list
    }

    #[test]
    fn read_only_types_match_however_they_are_written() {
        // Claude Code's "Explore", opencode's and Oh My Pi's "explore".
        assert!(is_read_only("Explore"));
        assert!(is_read_only("explore"));
        assert!(is_read_only("plan"));
        assert!(!is_read_only("task"));
        assert!(!is_read_only("general-purpose"));
    }

    #[test]
    fn calls_and_starts_pair_up_in_order() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.launching(Some("look around"), Some("Explore"), false);
        list.launching(Some("fix it"), None, false);
        list.started("x", "Explore", Some("/r/app"), start);
        list.started(
            "y",
            "general-purpose",
            Some("/r/app/.claude/worktrees/agent-y/src"),
            start,
        );
        let labels: Vec<String> = list.all().iter().map(Subagent::label).collect();
        assert_eq!(labels, ["look around", "fix it"]);
        assert_eq!(
            list.all()[1].worktree.as_deref(),
            Some("/r/app/.claude/worktrees/agent-y")
        );
        // The call's own answer has the last word.
        list.launched("y", Some("fix the parser"), false, start);
        assert_eq!(list.all()[1].label(), "fix the parser");
        assert_eq!(list.summary().as_deref(), Some("2 subagents running"));
    }

    #[test]
    fn calls_made_together_count_before_their_subagents_start() {
        let start = Instant::now();
        let mut list = Subagents::default();
        // Claude Code runs both calls' PreToolUse before either starts.
        list.launching(Some("alpha"), None, false);
        assert_eq!(list.launch_note(None, false), None);
        list.launching(Some("look"), Some("Explore"), false);
        list.launching(Some("own tree"), None, true);
        list.launching(Some("beta"), None, false);
        let note = list.launch_note(None, false).unwrap();
        assert!(note.starts_with(
            "Impulse: this subagent shares the checkout with 1 other subagent still running (\"alpha\")."
        ));
        list.started("a", "general-purpose", Some("/r/app"), start);
        assert_eq!(
            list.start_note("a").as_deref(),
            Some("Impulse: other subagents are working in this same checkout at the same time (\"beta\"). Change only the files your task needs, and read a file again right before editing it: another agent may have changed it.")
        );
        list.started("l", "Explore", Some("/r/app"), start);
        list.started(
            "w",
            "general-purpose",
            Some("/r/app/.claude/worktrees/w"),
            start,
        );
        list.started("b", "general-purpose", Some("/r/app"), start);
        assert!(list.start_note("b").unwrap().contains("(\"alpha\")"));
        assert_eq!(list.all()[3].label(), "beta");
    }

    #[test]
    fn a_worktree_shows_in_later_hooks() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.started("w", "general-purpose", Some("/r/app"), start);
        list.started("v", "general-purpose", Some("/r/app"), start);
        list.worked_in("w", "/r/app/.claude/worktrees/agent-w/src", "/r/app");
        assert_eq!(
            list.all()[0].worktree.as_deref(),
            Some("/r/app/.claude/worktrees/agent-w")
        );
        assert!(!list.all()[0].edits_shared_checkout());
        // The agent's own worktree isn't the subagent's.
        let own = "/r/app/.claude/worktrees/session";
        list.worked_in("v", own, own);
        assert_eq!(list.all()[1].worktree, None);
        // The first worktree it was seen in stays.
        list.worked_in("w", "/r/app/.claude/worktrees/other", "/r/app");
        assert_eq!(
            list.all()[0].worktree.as_deref(),
            Some("/r/app/.claude/worktrees/agent-w")
        );
    }

    #[test]
    fn a_new_batch_starts_when_none_run() {
        let start = Instant::now();
        let mut list = two(start);
        list.stopped("b", Some("  done\n"), at(start, 5));
        assert_eq!(list.all()[0].result.as_deref(), Some("done"));
        // Another while one runs joins the batch...
        list.launching(None, None, false);
        list.started("d", "general-purpose", None, at(start, 6));
        assert_eq!(list.all().len(), 3);
        assert_eq!(list.all()[2].label(), "general-purpose");
        list.stopped("c", None, at(start, 7));
        list.stopped("d", None, at(start, 7));
        assert_eq!(list.summary(), None);
        // ...one after all finished starts over.
        list.launching(Some("next"), None, false);
        list.started("e", "general-purpose", None, at(start, 9));
        assert_eq!(list.all().len(), 1);
    }

    #[test]
    fn a_call_that_returns_before_its_subagent_starts_keeps_its_name() {
        let start = Instant::now();
        let mut list = Subagents::default();
        // The worktree one returns first, and the next call's subagent
        // starts before it does.
        list.launching(Some("own tree"), None, false);
        list.launched("w", Some("own tree"), true, start);
        list.launching(Some("shared"), None, false);
        list.started("s", "general-purpose", Some("/r/app"), start);
        list.started(
            "w",
            "general-purpose",
            Some("/r/app/.claude/worktrees/agent-w"),
            start,
        );
        let labels: Vec<(String, bool)> = list
            .all()
            .iter()
            .map(|s| (s.label(), s.background))
            .collect();
        assert_eq!(
            labels,
            [("shared".into(), false), ("own tree".into(), true)]
        );
    }

    #[test]
    fn finishing_in_the_background_awaits_its_report() {
        let start = Instant::now();
        let mut list = two(start);
        list.launched("b", Some("write b"), true, start);
        list.launched("c", Some("write c"), true, start);
        list.stopped("b", None, at(start, 2));
        list.stopped("c", None, at(start, 3));
        assert_eq!(list.awaiting_reports(at(start, 7)), 2);
        // A subagent started before they're reported joins their batch.
        list.launching(Some("more"), Some("Explore"), false);
        list.started("d", "Explore", None, at(start, 4));
        assert_eq!(list.all().len(), 3);
        list.reported(&["b"]);
        assert_eq!(list.awaiting_reports(at(start, 7)), 1);
        list.reported(&["c"]);
        assert_eq!(list.awaiting_reports(at(start, 7)), 0);
        // Resumed, it will be reported again.
        list.started("b", "general-purpose", None, at(start, 5));
        list.stopped("b", None, at(start, 6));
        assert_eq!(list.awaiting_reports(at(start, 7)), 1);
    }

    #[test]
    fn a_report_that_never_comes_stops_being_waited_for() {
        let start = Instant::now();
        let mut list = two(start);
        list.launched("b", Some("write b"), true, start);
        list.launched("c", Some("write c"), true, start);
        list.stopped("b", None, at(start, 2));
        // Waited for while the turn goes on, however long it takes.
        assert_eq!(list.awaiting_reports(at(start, 600)), 1);
        assert_eq!(list.report_deadline(at(start, 600)), None);
        // From the turn's end on, for REPORT_WAIT.
        list.turn_ended(at(start, 600));
        let due = at(start, 600) + REPORT_WAIT;
        assert_eq!(list.report_deadline(at(start, 601)), Some(due));
        assert_eq!(list.awaiting_reports(due - Duration::from_secs(1)), 1);
        assert_eq!(list.awaiting_reports(due), 0);
        // One finishing after the turn ended is waited for from then.
        list.stopped("c", None, at(start, 700));
        assert_eq!(list.awaiting_reports(at(start, 700)), 1);
        assert_eq!(
            list.report_deadline(at(start, 700)),
            Some(at(start, 700) + REPORT_WAIT)
        );
        // Nothing waited for: a new turn doesn't wait for them again, and
        // the next subagent starts a new batch.
        let later = at(start, 700) + REPORT_WAIT;
        assert_eq!(list.awaiting_reports(later), 0);
        list.new_turn();
        list.turn_ended(later + Duration::from_secs(5));
        assert_eq!(list.awaiting_reports(later + Duration::from_secs(5)), 0);
        list.launching(Some("next"), None, false);
        list.started("e", "general-purpose", None, later);
        assert_eq!(list.all().len(), 1);
    }

    #[test]
    fn a_call_whose_subagent_never_starts_is_forgotten() {
        let start = Instant::now();
        let mut list = Subagents::default();
        // opencode's: the call returns, and its subagent never starts.
        list.launching(Some("write b"), Some("general"), false);
        list.launched("b", Some("write b"), true, start);
        list.turn_ended(at(start, 5));
        list.launching(Some("write c"), Some("general"), false);
        assert!(list.launch_note(Some("general"), false).is_some());
        let mut list = Subagents::default();
        list.launching(Some("write b"), Some("general"), false);
        list.launched("b", Some("write b"), true, start);
        list.turn_ended(start + LAUNCH_WAIT);
        list.launching(Some("write c"), Some("general"), false);
        assert_eq!(list.launch_note(Some("general"), false), None);
    }

    #[test]
    fn a_stop_says_which_are_still_running() {
        let start = Instant::now();
        let mut list = two(start);
        list.still_running(
            &[
                ("c".into(), "general-purpose".into(), "write c".into()),
                ("z".into(), "Plan".into(), "plan it".into()),
            ],
            at(start, 3),
        );
        let running: Vec<&str> = list.running().map(|s| s.id.as_str()).collect();
        assert_eq!(running, ["c", "z"]);
        assert_eq!(list.all()[2].label(), "plan it");
    }

    #[test]
    fn worktrees_are_claude_codes_folders() {
        assert_eq!(
            worktree_of("/r/app/.claude/worktrees/agent-a1"),
            Some("/r/app/.claude/worktrees/agent-a1".into())
        );
        assert_eq!(worktree_of("/r/app/.claude/worktrees/"), None);
        assert_eq!(worktree_of("/r/app"), None);
    }

    #[test]
    fn edits_at_the_same_time_clash() {
        let start = Instant::now();
        let mut list = two(start);
        assert_eq!(list.edited(Some("b"), "/r/app/x.rs", at(start, 1)), None);
        // The same agent again is no clash.
        assert_eq!(list.edited(Some("b"), "/r/app/x.rs", at(start, 2)), None);
        assert_eq!(
            list.edited(Some("c"), "/r/app/x.rs", at(start, 3)),
            Some(Clash::WhileRunning(Some("write b".into())))
        );
        // The agent itself, while c still runs, and c after it.
        assert_eq!(
            list.edited(None, "/r/app/x.rs", at(start, 4)),
            Some(Clash::WithRunningSubagent("write c".into()))
        );
        assert_eq!(
            list.edited(Some("c"), "/r/app/x.rs", at(start, 5)),
            Some(Clash::WhileRunning(None))
        );
        // Once c is done, the agent taking its work over is no clash.
        list.edited(Some("c"), "/r/app/y.rs", at(start, 7));
        list.stopped("c", None, at(start, 8));
        assert_eq!(list.edited(None, "/r/app/y.rs", at(start, 9)), None);
    }

    #[test]
    fn edits_before_a_subagent_started_dont_clash() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.edited(None, "/r/app/x.rs", start);
        list.launching(Some("write b"), None, false);
        list.started("b", "general-purpose", None, at(start, 2));
        // The batch starts afresh, and the file was changed before b began.
        assert_eq!(list.edited(Some("b"), "/r/app/x.rs", at(start, 3)), None);
    }

    /// opencode's order: both calls before, both return with their
    /// subagents in the background, then each subagent starts.
    #[test]
    fn subagents_starting_after_their_calls_returned_are_told() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.launching(Some("write b"), Some("general"), false);
        list.launching(Some("write c"), Some("general"), false);
        assert!(list.launch_note(Some("general"), false).is_some());
        list.launched("b", Some("write b"), true, start);
        list.launched("c", Some("write c"), true, start);
        list.started("b", "general", Some("/r/app"), start);
        assert!(list
            .start_note("b")
            .is_some_and(|note| note.contains("(\"write c\")")));
        list.started("c", "general", Some("/r/app"), start);
        assert!(list
            .start_note("c")
            .is_some_and(|note| note.contains("(\"write b\")")));
        assert_eq!(
            list.all()
                .iter()
                .map(|s| (s.label(), s.background))
                .collect::<Vec<_>>(),
            [("write b".to_string(), true), ("write c".to_string(), true)]
        );
    }

    #[test]
    fn an_edit_over_anothers_is_stopped_once() {
        let start = Instant::now();
        let mut list = two(start);
        // Nobody edited it yet, and b's own edits are b's.
        assert_eq!(list.before_edit(Some("b"), "/r/app/x.rs"), None);
        list.edited(Some("b"), "/r/app/x.rs", at(start, 1));
        assert_eq!(list.before_edit(Some("b"), "/r/app/x.rs"), None);
        assert_eq!(
            list.before_edit(Some("c"), "/r/app/x.rs"),
            Some(Clash::WhileRunning(Some("write b".into())))
        );
        // The retry, after reading the file again, goes through, and isn't
        // told about it again once made.
        assert_eq!(list.before_edit(Some("c"), "/r/app/x.rs"), None);
        assert_eq!(list.edited(Some("c"), "/r/app/x.rs", at(start, 2)), None);
        // A new edit of b's stops c again.
        list.edited(Some("b"), "/r/app/x.rs", at(start, 3));
        assert_eq!(
            list.before_edit(Some("c"), "/r/app/x.rs"),
            Some(Clash::WhileRunning(Some("write b".into())))
        );
        // The agent itself, over a subagent still running.
        assert_eq!(
            list.before_edit(None, "/r/app/x.rs"),
            Some(Clash::WithRunningSubagent("write b".into()))
        );
        assert_eq!(list.before_edit(None, "/r/app/x.rs"), None);
    }

    #[test]
    fn launching_beside_editors_says_so_once() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.launching(Some("look"), Some("Explore"), false);
        list.started("x", "Explore", None, start);
        // Readers don't count.
        assert_eq!(list.launch_note(None, false), None);
        list.launching(Some("write b"), None, false);
        list.started("b", "general-purpose", None, start);
        assert_eq!(list.launch_note(Some("Explore"), false), None);
        assert_eq!(list.launch_note(None, true), None);
        let note = list.launch_note(None, false).unwrap();
        assert!(note.starts_with(
            "Impulse: this subagent shares the checkout with 1 other subagent still running (\"write b\")."
        ));
        assert_eq!(list.launch_note(None, false), None);
    }

    #[test]
    fn antigravity_launches_are_told_of_its_own_isolation() {
        let start = Instant::now();
        let mut list = Subagents::default();
        assert!(!list.is_launching());
        list.launching(Some("write b"), Some("coder"), false);
        assert!(list.is_launching());
        assert_eq!(list.launching_type(), Some("coder"));
        list.started("b", "coder", None, start);
        assert!(!list.is_launching());
        list.launching(Some("write c"), None, false);
        let note = list.agy_launch_note(None, false).unwrap();
        assert!(note.contains("(\"write b\")"));
        assert!(note.ends_with("Workspace: \"branch\" on the invoke_subagent call."));
        assert_eq!(list.agy_launch_note(None, false), None, "once a batch");
    }

    #[test]
    fn antigravitys_research_subagents_only_read() {
        assert!(is_read_only("research"));
        let mut list = Subagents::default();
        list.launching(Some("look around"), Some("research"), false);
        assert_eq!(list.agy_launch_note(Some("research"), false), None);
        list.started("r", "research", None, Instant::now());
        assert!(!list.all()[0].edits_shared_checkout());
    }

    #[test]
    fn isolated_antigravity_subagents_do_not_warn_about_shared_checkout() {
        let start = Instant::now();
        let mut list = Subagents::default();
        // Workspace: "branch" or "share" sets isolated = true, with a cwd
        // outside /.claude/worktrees/.
        list.launching(Some("own branch"), Some("coder"), true);
        assert_eq!(list.agy_launch_note(Some("coder"), true), None);
        list.started("b", "coder", Some("/tmp/agy-branch/app"), start);
        assert!(!list.all()[0].edits_shared_checkout());
        assert_eq!(list.start_note("b"), None);

        // Launching a shared-checkout subagent beside an isolated one shouldn't
        // warn either side.
        list.launching(Some("shared"), Some("coder"), false);
        assert_eq!(list.agy_launch_note(Some("coder"), false), None);
        list.started("c", "coder", Some("/r/app"), start);
        assert!(list.all()[1].edits_shared_checkout());
        assert_eq!(list.start_note("c"), None);

        // And launching another isolated subagent beside a shared one doesn't
        // warn either.
        list.launching(Some("own share"), Some("coder"), true);
        assert_eq!(list.agy_launch_note(Some("coder"), true), None);
        list.started("d", "coder", Some("/tmp/agy-share/app"), start);
        assert!(!list.all()[2].edits_shared_checkout());
        assert_eq!(list.start_note("d"), None);
        assert_eq!(list.start_note("c"), None);
    }

    #[test]
    fn failed_subagent_launch_clears_matching_pending_call() {
        let mut list = Subagents::default();
        list.launching(Some("alpha"), Some("coder"), false);
        list.launching(Some("beta"), Some("research"), false);
        assert!(list.is_launching());
        list.launch_failed(Some("beta"), Some("research"));
        assert!(list.is_launching());
        assert_eq!(list.launching_type(), Some("coder"));
        list.launch_failed(Some("alpha"), Some("coder"));
        assert!(!list.is_launching());
    }

    #[test]
    fn antigravitys_turn_can_end_with_subagents_going_on() {
        let start = Instant::now();
        let mut list = Subagents::default();
        list.launching(Some("write b"), Some("coder"), false);
        list.started("b", "coder", None, start);
        list.launching(Some("write c"), Some("coder"), false);
        // Its Stop isn't fully idle: b runs on, c is yet to start.
        list.turn_ended_in_background(start + Duration::from_secs(1));
        assert_eq!(list.running_count(), 1);
        assert!(list.is_launching(), "c's call is kept for it");
        list.started("c", "coder", None, start + Duration::from_secs(2));
        assert_eq!(list.all()[1].description.as_deref(), Some("write c"));
        assert!(list.all().iter().all(|s| s.background));
        list.stopped("b", Some("b done"), start + Duration::from_secs(3));
        list.stopped("c", Some("c done"), start + Duration::from_secs(4));
        assert_eq!(list.running_count(), 0);
        assert_eq!(
            list.awaiting_reports(start + Duration::from_secs(5)),
            2,
            "their results are for another turn"
        );
        // The agent's next turn takes them.
        list.new_turn();
        list.all_reported();
        assert_eq!(list.awaiting_reports(start + Duration::from_secs(5)), 0);
    }

    #[test]
    fn subagents_starting_beside_editors_are_told() {
        let start = Instant::now();
        let mut list = two(start);
        assert_eq!(list.start_note("b").as_deref(), Some("Impulse: other subagents are working in this same checkout at the same time (\"write c\"). Change only the files your task needs, and read a file again right before editing it: another agent may have changed it."));
        list.launching(Some("own tree"), None, false);
        list.started(
            "w",
            "general-purpose",
            Some("/r/app/.claude/worktrees/w"),
            start,
        );
        assert_eq!(list.start_note("w"), None);
    }

    #[test]
    fn notes_name_who_else_edited() {
        assert_eq!(
            Clash::WhileRunning(None).note("src/x.rs"),
            "Impulse: src/x.rs was also edited by the agent that started you while you were working, in this same checkout. Read the file again before changing it, so neither of you overwrites the other, and mention it when you report back."
        );
        assert!(Clash::WithRunningSubagent("write c".into())
            .note("x.rs")
            .starts_with("Impulse: your subagent \"write c\" also edited x.rs"));
        assert!(Clash::WhileRunning(Some("write b".into()))
            .warning("x.rs")
            .starts_with("Impulse: stopped this edit of x.rs: another subagent (\"write b\") changed it while you were working"));
    }

    #[test]
    fn revision_only_bumps_on_visible_changes() {
        let start = Instant::now();
        let mut list = Subagents::default();
        assert_eq!(list.revision(), 0);

        // Clearing an empty list is a no-op.
        list.clear();
        assert_eq!(list.revision(), 0);

        // Starting bumps revision.
        list.started("a", "Explore", None, start);
        let r1 = list.revision();
        assert!(r1 > 0);

        // First tool use bumps; repeating the same tool does not.
        list.used_tool("a", "Read");
        let r2 = list.revision();
        assert!(r2 > r1);
        list.used_tool("a", "Read");
        assert_eq!(list.revision(), r2);

        // Switching to a different tool bumps.
        list.used_tool("a", "Grep");
        let r3 = list.revision();
        assert!(r3 > r2);

        // Unknown subagent tool use is a no-op.
        list.used_tool("missing", "Edit");
        assert_eq!(list.revision(), r3);

        // No-op launched (same description, same background flag) does not bump.
        list.launched("a", Some("search"), false, start);
        let r4 = list.revision();
        assert!(r4 > r3);
        list.launched("a", Some("search"), false, start);
        assert_eq!(list.revision(), r4);

        // No-op worked_in outside a claude worktree does not bump.
        list.worked_in("a", "/r/app", "/r/app");
        assert_eq!(list.revision(), r4);

        // Stopping bumps.
        list.stopped("a", Some("done"), at(start, 2));
        let r5 = list.revision();
        assert!(r5 > r4);

        // still_running with empty list when already stopped does not bump.
        list.still_running(&[], at(start, 3));
        assert_eq!(list.revision(), r5);

        // Clearing a non-empty list bumps and preserves the monotonic counter.
        list.clear();
        assert!(list.revision() > r5);
    }
}
