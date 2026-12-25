//! Beside the list, what the selected row stands for: an agent with the end
//! of its terminal's output, its last turn's changes, its messages and what
//! its row leaves out; or a request, a finish, a subagent or a message in
//! full.
//!
//! The output is a copy of the terminal's last lines as text. The terminal
//! itself is never drawn here: that would tell its program a new size
//! (`TerminalView::fit`) and make it redraw. A blocked agent is answered by
//! putting the keyboard in that output on purpose; then the keys pressed go
//! to its program, one by one, while it still waits for an answer.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    div, prelude::*, px, Context, Div, EntityId, FocusHandle, FontWeight, KeyDownEvent, Pixels,
    Point, Role, ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
};
use impulse_git::types::FileChange;
use impulse_kit::agents::counts::AgentNeed;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::render::{action_button, line, status_color};
use super::rows::{AgentEntry, Row, RowKey, SubagentEntry};
use super::AgentActivityView;
use crate::terminal_view::TerminalView;
use crate::workbench_chrome::{diff_stat, hsla, icon, icon_button};

/// Lines of output shown: enough of a question for its choices.
const TAIL_LINES: usize = 16;
const QUESTION_LINES: usize = 26;

/// At most this often the output is read again while it changes.
const TAIL_EVERY: Duration = Duration::from_millis(120);

/// Keys pressed this soon after a question came up, or the box got the
/// keyboard, were meant for what was there before.
const SETTLE: Duration = Duration::from_millis(350);

const FILES_SHOWN: usize = 8;

/// What's shown, worked out by the view.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct DetailData {
    pub row: Option<Row>,
    /// The agent it's about, also for a wait and its finished subagents.
    pub agent: Option<AgentEntry>,
    pub subagents: Vec<SubagentEntry>,
    /// Its latest messages: who, what and the reply.
    pub messages: Vec<super::model::MessageEntry>,
}

/// The turn, how many there are, the agent's state and its workspace's line
/// counts: what the files of a turn were read for.
type ChangesKey = (String, usize, AgentState, Option<(usize, usize)>);

/// The files of the agent's last turn.
#[derive(Default)]
struct Changes {
    key: Option<ChangesKey>,
    files: Rc<Vec<FileChange>>,
    read: bool,
    _task: Option<Task<()>>,
}

pub(crate) struct ActivityDetail {
    pub(crate) palette: ChromePalette,
    host: WeakEntity<AgentActivityView>,
    /// Where its head ends in the window, for the toasts to stay below.
    bottom: Rc<std::cell::Cell<f32>>,
    data: DetailData,
    /// A back button, as the list isn't beside it.
    narrow: bool,
    /// The arrow keys scroll it.
    active: bool,
    scroll: ScrollHandle,
    pub(crate) answer: FocusHandle,
    /// The question the keyboard is answering, and since when it could.
    answering: Option<(Instant, Instant)>,
    terminal: Option<(WeakEntity<TerminalView>, Subscription)>,
    tail: SharedString,
    tail_version: u64,
    tail_wait: Option<Task<()>>,
    changes: Changes,
}

impl ActivityDetail {
    pub(crate) fn new(
        palette: ChromePalette,
        host: WeakEntity<AgentActivityView>,
        bottom: Rc<std::cell::Cell<f32>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            palette,
            host,
            bottom,
            data: DetailData::default(),
            narrow: false,
            active: false,
            scroll: ScrollHandle::new(),
            answer: cx.focus_handle(),
            answering: None,
            terminal: None,
            tail: SharedString::default(),
            tail_version: 0,
            tail_wait: None,
            changes: Changes::default(),
        }
    }

    pub(crate) fn set_place(&mut self, narrow: bool, active: bool, cx: &mut Context<Self>) {
        if (self.narrow, self.active) != (narrow, active) {
            (self.narrow, self.active) = (narrow, active);
            cx.notify();
        }
    }

    fn terminal(&self) -> Option<gpui_kit::Entity<TerminalView>> {
        self.terminal.as_ref()?.0.upgrade()
    }

    pub(crate) fn show(
        &mut self,
        data: DetailData,
        terminal: Option<gpui_kit::Entity<TerminalView>>,
        cx: &mut Context<Self>,
    ) {
        let key = |d: &DetailData| d.row.as_ref().and_then(Row::key);
        let other = key(&self.data) != key(&data);
        let changed = self.data != data;
        if other {
            self.scroll.set_offset(Point::default());
        }
        let id = |t: &gpui_kit::Entity<TerminalView>| t.entity_id();
        if self.terminal().as_ref().map(id) != terminal.as_ref().map(id) {
            self.answering = None;
            self.tail_wait = None;
            self.tail_version = 0;
            self.tail = SharedString::default();
            self.changes = Changes::default();
            self.terminal = terminal.map(|t| {
                let follow = cx.observe(&t, |detail, _, cx| detail.output_changed(cx));
                (t.downgrade(), follow)
            });
        }
        self.data = data;
        self.read_tail(cx);
        self.read_changes(cx);
        if changed || other {
            cx.notify();
        }
    }

    /// The terminal notified: read its output again soon, once for all
    /// that comes until then, and only while it's looked at.
    fn output_changed(&mut self, cx: &mut Context<Self>) {
        let version = self
            .terminal()
            .map_or(0, |t| t.read(cx).backend.output_version());
        if self.tail_wait.is_some() || version == self.tail_version {
            return;
        }
        self.tail_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TAIL_EVERY).await;
            let _ = this.update(cx, |detail, cx| {
                detail.tail_wait = None;
                let seen = detail
                    .host
                    .upgrade()
                    .is_some_and(|host| host.read(cx).is_visible(cx));
                if seen {
                    detail.read_tail(cx);
                }
            });
        }));
    }

    fn read_tail(&mut self, cx: &mut Context<Self>) {
        let Some(terminal) = self.terminal() else {
            return;
        };
        let view = terminal.read(cx);
        let lines = if view.asks_something() {
            QUESTION_LINES
        } else {
            TAIL_LINES
        };
        let version = view.backend.output_version();
        let tail = view.tail(lines);
        self.tail_version = version;
        if self.tail.as_ref() != tail.as_str() {
            self.tail = tail.into();
            cx.notify();
        }
    }

    /// The last turn's files, read in the background once per turn and
    /// again when the workspace's changes do.
    fn read_changes(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = &self.data.agent else {
            return;
        };
        let key = Some((
            agent.pane.clone(),
            agent.turn_count,
            agent.state,
            agent.workspace.diff_stat,
        ));
        if self.changes.key == key {
            return;
        }
        self.changes.key = key;
        let Some(turn) = crate::agent_checkpoints::last_turn(&agent.pane) else {
            return;
        };
        let read = cx.background_spawn(async move {
            impulse_git::scoped_diff::changed_files_in_scope(&turn.repo_root, &turn.scope())
                .unwrap_or_default()
        });
        self.changes._task = Some(cx.spawn(async move |this, cx| {
            let files = read.await;
            let _ = this.update(cx, |detail, cx| {
                detail.changes.files = Rc::new(files);
                detail.changes.read = true;
                cx.notify();
            });
        }));
    }

    // MARK: Answering

    /// The keyboard goes to the question, if there still is one.
    pub(crate) fn start_answering(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(terminal) = self.terminal() else {
            return false;
        };
        if !terminal.read(cx).asks_something() {
            return false;
        }
        // What's answered is what's shown.
        self.read_tail(cx);
        self.answering = Some((terminal.read(cx).agent.machine.since(), Instant::now()));
        self.scroll.set_offset(Point::default());
        window.focus(&self.answer, cx);
        cx.notify();
        true
    }

    fn answer_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        // The app's and the desktop's shortcuts stay theirs.
        if k.modifiers.platform {
            return;
        }
        cx.stop_propagation();
        if k.key == "escape" && k.modifiers.shift {
            return self.stop_answering(window, cx);
        }
        let Some(terminal) = self.terminal() else {
            return self.stop_answering(window, cx);
        };
        let (asks, since) = {
            let t = terminal.read(cx);
            (t.asks_something(), t.agent.machine.since())
        };
        if !asks {
            return self.stop_answering(window, cx);
        }
        // Another question than the one the keyboard was put to: it gets a
        // moment on screen before a key counts.
        let now = Instant::now();
        let (question, from) = *self.answering.get_or_insert((since, now));
        if question != since {
            self.answering = Some((since, now));
            self.read_tail(cx);
            return cx.notify();
        }
        // A key held down answers once.
        if event.is_held || now.duration_since(from) < SETTLE {
            return;
        }
        terminal.update(cx, |t, cx| t.answer_key(k, cx));
        if !terminal.read(cx).asks_something() {
            self.stop_answering(window, cx);
        }
    }

    fn stop_answering(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.answering = None;
        let host = self.host.clone();
        window.defer(cx, move |window, cx| {
            let _ = host.update(cx, |view, cx| view.focus_list(window, cx));
        });
        cx.notify();
    }

    /// Scroll it by the keyboard.
    pub(crate) fn scroll_by(&mut self, pages: f32, lines: f32, cx: &mut Context<Self>) {
        let page = self.scroll.bounds().size.height * 0.85;
        let mut offset = self.scroll.offset();
        let furthest = -self.scroll.max_offset().y;
        offset.y = (offset.y - page * pages - px(40.) * lines)
            .max(furthest)
            .min(Pixels::ZERO);
        self.scroll.set_offset(offset);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_state(&self, window: &Window) -> serde_json::Value {
        serde_json::json!({
            "tail": self.tail.as_ref(),
            "answering": self.answer.is_focused(window),
            "files": self.changes.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
            "messages": self.data.messages.len(),
        })
    }

    // MARK: Drawing

    fn heading(&self, text: &'static str) -> Div {
        div()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(self.palette.text_tertiary))
            .child(text)
    }

    fn block(&self, title: &'static str, inside: impl IntoElement) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(self.heading(title))
            .child(inside)
    }

    fn paragraph(&self, text: impl Into<SharedString>, color: KitRgba) -> Div {
        div()
            .min_w_0()
            .text_size(px(12.))
            .line_height(gpui_kit::relative(1.45))
            .text_color(hsla(color))
            .child(text.into())
    }

    /// What it's about and what can be done, over the scrolled part.
    fn head(&self, row: &Row, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let (title, under, color) = match (row, &self.data.agent) {
            (
                Row::Subagent {
                    subagent, duration, ..
                },
                _,
            ) => (
                subagent.label.clone(),
                format!("{} · {duration}", subagent_kind(subagent)),
                p.text_secondary,
            ),
            (Row::Request { request, age, .. }, _) => (
                request.title.clone(),
                format!("{} · {age}", request.requester),
                p.text_secondary,
            ),
            (Row::Finish { finish, .. }, _) => {
                (finish.headline(), finish.place(), p.text_secondary)
            }
            (Row::Message { message, age, .. }, _) => (
                format!("{} → {}", message.sender_label, message.target_label),
                format!("{} · {age}", message.status.label()),
                status_color(&message.status, p),
            ),
            (_, Some(agent)) => (
                agent.place(),
                match agent.need() {
                    Some(AgentNeed::Blocked) => "Waits for your answer".into(),
                    Some(AgentNeed::HeldMessages) => agent.headline(),
                    None => crate::agent_views::state_label(agent.state).to_string(),
                },
                if agent.need().is_some() {
                    p.attention
                } else {
                    p.text_secondary
                },
            ),
            _ => (String::new(), String::new(), p.text_secondary),
        };
        // A wait's or a fold's agent is what it's about.
        let (key, actions) = match (row, &self.data.agent) {
            (Row::Wait { .. } | Row::Finished { .. }, Some(agent)) => (
                Some(RowKey::Agent(agent.terminal)),
                super::rows::agent_actions(agent),
            ),
            _ => (row.key(), row.actions()),
        };
        let buttons = key.map(|key| {
            div().flex().flex_wrap().gap(px(6.)).children(
                actions
                    .iter()
                    .enumerate()
                    .map(|(n, action)| action_button(&key, action, n == 0, &self.host, p)),
            )
        });
        let bottom = self.bottom.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.))
            .px(px(16.))
            .py(px(12.))
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| bottom.set(f32::from(bounds.bottom())),
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(self.narrow, |d| {
                        d.child(
                            icon_button(
                                "act-back",
                                "chevron-left",
                                "Back to the list (Esc)",
                                24.,
                                14.,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                |detail, _, window, cx| {
                                    let _ = detail
                                        .host
                                        .update(cx, |view, cx| view.leave_detail(window, cx));
                                },
                            )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(line(title, 13., p.text).font_weight(FontWeight::SEMIBOLD))
                            .child(line(under, 11.5, color)),
                    ),
            )
            .children(buttons)
    }

    /// The end of the terminal's output. While the agent waits for an
    /// answer it takes the keyboard when clicked.
    fn output(&self, agent: &AgentEntry, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let asks = agent.need() == Some(AgentNeed::Blocked);
        let focused = asks && self.answer.is_focused(window);
        let text = if self.tail.is_empty() {
            SharedString::from("Nothing printed yet.")
        } else {
            self.tail.clone()
        };
        let mut screen = div()
            .id("act-output")
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(metrics::RADIUS_SMALL + 2.))
            .bg(hsla(p.window))
            .border_1()
            .border_color(hsla(if focused {
                p.accent
            } else if asks {
                p.attention.opacity(0.6)
            } else {
                p.hairline
            }))
            .font_family("JetBrains Mono")
            .text_size(px(11.))
            .line_height(gpui_kit::relative(1.45))
            .text_color(hsla(if self.tail.is_empty() {
                p.text_tertiary
            } else {
                p.text_secondary
            }))
            .role(Role::Terminal)
            .aria_label(format!("Output of {}", agent.place()))
            .aria_value(text.clone())
            .child(text);
        if asks {
            // The terminal's context, so its keys (Tab, Ctrl+C on Linux)
            // reach the program here as they do there.
            screen = screen
                .track_focus(&self.answer)
                .key_context(crate::terminal_view::CONTEXT)
                .cursor_pointer()
                .on_key_down(cx.listener(Self::answer_key))
                .on_click(cx.listener(|detail, _, window, cx| {
                    detail.start_answering(window, cx);
                }));
        }
        let hint = asks.then(|| {
            let (text, color) = if focused {
                (
                    format!(
                        "Your keys go to {}. Shift+Esc goes back to the list.",
                        agent.agent_name
                    ),
                    p.accent,
                )
            } else {
                (
                    "Click the output, or press A, to answer with your keyboard.".to_string(),
                    p.text_secondary,
                )
            };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon("keyboard", 12., color))
                .child(line(text, 11.5, color))
        });
        self.block(
            if asks { "Question" } else { "Output" },
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(screen)
                .children(hint),
        )
    }

    fn changes(&self, agent: &AgentEntry) -> Option<Div> {
        let files = &self.changes.files;
        if agent.turn_count == 0 || !self.changes.read {
            return None;
        }
        let p = &self.palette;
        let title = if matches!(agent.state, AgentState::Working | AgentState::NeedsInput) {
            "Changed this turn"
        } else {
            "Changed in the last turn"
        };
        if files.is_empty() {
            return Some(self.block(title, self.paragraph("No files.", p.text_secondary)));
        }
        let host = self.host.clone();
        let key = RowKey::Agent(agent.terminal);
        let more = files.len().saturating_sub(FILES_SHOWN);
        let list = div()
            .id("act-files")
            .role(Role::Button)
            .aria_label("Review the turn's changes")
            .flex()
            .flex_col()
            .gap(px(3.))
            .mx(px(-6.))
            .px(px(6.))
            .py(px(3.))
            .rounded(px(metrics::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .on_click(move |_, window, cx| {
                let _ = host.update(cx, |view, cx| {
                    view.perform(&key, super::rows::Act::ReviewTurn, window, cx)
                });
            })
            .children(files.iter().take(FILES_SHOWN).map(|file| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        line(file.path.clone(), 11.5, p.text)
                            .font_family("JetBrains Mono")
                            .flex_1(),
                    )
                    .children(file.added.zip(file.removed).map(|(added, removed)| {
                        div().flex_none().child(diff_stat(added, removed, p))
                    }))
            }))
            .when(more > 0, |d| {
                d.child(line(format!("and {more} more"), 11.5, p.text_tertiary))
            });
        Some(self.block(title, list))
    }

    fn messages(&self) -> Option<Div> {
        let p = &self.palette;
        if self.data.messages.is_empty() {
            return None;
        }
        let list = div().flex().flex_col().gap(px(8.)).children(
            self.data.messages.iter().enumerate().map(|(n, m)| {
                let (host, key) = (self.host.clone(), RowKey::Message(m.key.clone()));
                div()
                    .id(("act-detail-message", n))
                    .role(Role::Button)
                    .aria_label(format!("Message: {}", m.body_preview))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.hover)))
                    .on_click(move |_, window, cx| {
                        let _ = host.update(cx, |view, cx| view.reveal(key.clone(), window, cx));
                    })
                    .child(line(m.body_preview.clone(), 12., p.text))
                    .child(line(
                        match &m.reply_preview {
                            Some(reply) => {
                                format!("{} → {}: {reply}", m.sender_label, m.target_label)
                            }
                            None => format!(
                                "{} → {} · {}",
                                m.sender_label,
                                m.target_label,
                                m.status.label()
                            ),
                        },
                        11.,
                        p.text_secondary,
                    ))
            }),
        );
        Some(self.block("Messages", list))
    }

    /// What the row leaves out, one to a line.
    fn facts(&self, agent: &AgentEntry) -> Div {
        let p = &self.palette;
        let w = &agent.workspace;
        let mut facts: Vec<(&'static str, String, KitRgba)> = Vec::new();
        if !w.branch.is_empty() {
            facts.push(("Branch", w.branch.clone(), p.text));
        }
        facts.push((
            "Folder",
            crate::workbench_chrome::abbreviate_home(&w.root.to_string_lossy()),
            p.text,
        ));
        if agent.turn_count > 0 {
            facts.push(("Turns", agent.turn_count.to_string(), p.text));
        }
        if !w.ports.is_empty() {
            facts.push(("Listening", w.ports.clone(), p.text));
        }
        if w.errors > 0 {
            let s = if w.errors == 1 { "" } else { "s" };
            facts.push(("Problems", format!("{} error{s}", w.errors), p.danger));
        }
        if w.overlaps > 0 {
            facts.push(("Overlaps", w.overlaps_with.clone(), p.warning));
        }
        let running = self.data.subagents.iter().filter(|s| s.running).count();
        if !self.data.subagents.is_empty() {
            let finished = self.data.subagents.len() - running;
            facts.push((
                "Subagents",
                format!("{running} running, {finished} finished"),
                p.text,
            ));
        }
        let list = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(facts.into_iter().map(|(name, value, color)| {
                div()
                    .flex()
                    .gap(px(10.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(72.))
                            .text_color(hsla(p.text_tertiary))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(hsla(color))
                            .child(value),
                    )
            }));
        self.block("Workspace", list)
    }

    fn agent_body(&self, agent: &AgentEntry, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let asks = agent.need() == Some(AgentNeed::Blocked);
        let question = agent.question().filter(|_| asks);
        body()
            .children(question.map(|q| self.paragraph(q, p.text)))
            .child(self.output(agent, window, cx))
            .children(self.changes(agent))
            .children(self.messages())
            .children(
                agent
                    .workspace
                    .brief
                    .clone()
                    .map(|brief| self.block("Task", self.paragraph(brief, p.text))),
            )
            .child(self.facts(agent))
    }

    fn body(&self, row: &Row, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        match row {
            Row::Request { request, .. } => body()
                .children(request.summary.clone().filter(|s| !s.is_empty()).map(|s| {
                    // Whole, with what would hide in it written out.
                    let lines = s.lines().map(impulse_kit::hidden_text::revealed);
                    self.paragraph(lines.collect::<Vec<_>>().join("\n"), p.text)
                }))
                .children(request.repository.clone().map(|r| {
                    self.block(
                        "Repository",
                        self.paragraph(crate::workbench_chrome::abbreviate_home(&r), p.text),
                    )
                })),
            Row::Finish { finish, .. } => {
                body().child(self.paragraph(finish.detail.clone(), p.text))
            }
            Row::Subagent { subagent, .. } => self.subagent_body(subagent),
            Row::Message { message, .. } => {
                let failed = match &message.status {
                    crate::agent_messages::MessageDeliveryStatus::Failed(why) => Some(why.clone()),
                    _ => message.waiting_for.clone(),
                };
                body()
                    .children(failed.map(|why| self.paragraph(why, p.attention)))
                    .child(self.block("Message", self.paragraph(message.full_body.clone(), p.text)))
                    .children(
                        message
                            .full_reply
                            .clone()
                            .map(|r| self.block("Reply", self.paragraph(r, p.text))),
                    )
            }
            _ => match &self.data.agent {
                Some(agent) => self.agent_body(agent, window, cx),
                None => body(),
            },
        }
    }

    fn subagent_body(&self, subagent: &SubagentEntry) -> Div {
        let p = &self.palette;
        let state = match (&subagent.last_tool, subagent.running) {
            (Some(tool), true) => format!("Using {tool}"),
            (None, true) => "Working".into(),
            (_, false) if subagent.awaits_report => {
                format!("Finished; {} hasn't read its report", subagent.parent_name)
            }
            (_, false) => "Finished".into(),
        };
        body()
            .child(self.paragraph(state, p.text))
            .children(subagent.edits_shared_checkout.then(|| {
                self.paragraph(
                    format!("It edits {}'s own checkout.", subagent.parent_name),
                    p.warning,
                )
            }))
            .children(subagent.worktree.clone().map(|w| {
                self.block(
                    "Worktree",
                    self.paragraph(crate::workbench_chrome::abbreviate_home(&w), p.text),
                )
            }))
            .children(
                subagent
                    .result
                    .clone()
                    .filter(|r| !r.trim().is_empty())
                    .map(|r| self.block("Report", self.paragraph(r, p.text))),
            )
    }
}

fn subagent_kind(subagent: &SubagentEntry) -> String {
    if subagent.role.is_empty() {
        format!("Subagent of {}", subagent.parent_name)
    } else {
        format!("{} subagent of {}", subagent.role, subagent.parent_name)
    }
}

fn body() -> Div {
    div().flex().flex_col().gap(px(18.)).px(px(16.)).py(px(14.))
}

impl Render for ActivityDetail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The question went away while it had the keyboard.
        let asks = self
            .data
            .agent
            .as_ref()
            .is_some_and(|a| a.need() == Some(AgentNeed::Blocked));
        if self.answering.is_some() && !asks {
            self.answering = None;
            let (host, answer) = (self.host.clone(), self.answer.clone());
            window.defer(cx, move |window, cx| {
                // The box isn't drawn any more, so nothing has the keyboard.
                if answer.is_focused(window) || window.focused(cx).is_none() {
                    let _ = host.update(cx, |view, cx| view.focus_list(window, cx));
                }
            });
        }
        let p = self.palette.clone();
        let row = self.data.row.clone();
        let base = div()
            .id("agent-activity-detail")
            .role(Role::Region)
            .aria_label("Details")
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.content))
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(p.text))
            .when(self.active && !self.narrow, |d| {
                d.border_1().border_color(hsla(p.accent.opacity(0.6)))
            });
        let Some(row) = row.filter(|r| r.key().is_some_and(|k| k.has_detail())) else {
            return base.child(
                div()
                    .flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(hsla(p.text_tertiary))
                    .child("Select a row to see more"),
            );
        };
        let head = self.head(&row, cx);
        let body = self.body(&row, window, cx);
        base.child(head).child(
            div()
                .id("agent-activity-detail-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(body),
        )
    }
}

/// The terminal a row is about.
pub(crate) fn terminal_of(row: &Row) -> Option<EntityId> {
    match row {
        Row::Agent { agent, .. } => Some(agent.terminal),
        Row::Finished { terminal, .. } => Some(*terminal),
        Row::Wait { terminal, .. } => *terminal,
        Row::Subagent { subagent, .. } => Some(subagent.parent),
        _ => None,
    }
}
