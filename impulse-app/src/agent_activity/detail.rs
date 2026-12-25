//! Beside the list, what the selected row stands for: an agent with what it
//! asks or last said, its last turn's changes, its messages and what its row
//! leaves out; or a request, a finish, a subagent or a message in full.
//!
//! Text only, as it was reported. An agent's terminal isn't shown here, so
//! nothing here types into one either: Answer goes to the terminal.

use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, Context, Div, EntityId, FontWeight, Pixels, Point, Role, ScrollHandle,
    SharedString, Task, WeakEntity, Window,
};
use impulse_git::types::FileChange;
use impulse_kit::agents::counts::AgentNeed;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::render::{action_button, line, status_color};
use super::rows::{Act, AgentEntry, Row, RowKey, SubagentEntry};
use super::AgentActivityView;
use crate::workbench_chrome::{diff_stat, hsla, icon_button};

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
    changes: Changes,
}

impl ActivityDetail {
    pub(crate) fn new(
        palette: ChromePalette,
        host: WeakEntity<AgentActivityView>,
        bottom: Rc<std::cell::Cell<f32>>,
    ) -> Self {
        Self {
            palette,
            host,
            bottom,
            data: DetailData::default(),
            narrow: false,
            active: false,
            scroll: ScrollHandle::new(),
            changes: Changes::default(),
        }
    }

    pub(crate) fn set_place(&mut self, narrow: bool, active: bool, cx: &mut Context<Self>) {
        if (self.narrow, self.active) != (narrow, active) {
            (self.narrow, self.active) = (narrow, active);
            cx.notify();
        }
    }

    pub(crate) fn show(&mut self, data: DetailData, cx: &mut Context<Self>) {
        let key = |d: &DetailData| d.row.as_ref().and_then(Row::key);
        let terminal = |d: &DetailData| d.agent.as_ref().map(|a| a.terminal);
        let changed = self.data != data;
        if key(&self.data) != key(&data) {
            self.scroll.set_offset(Point::default());
        }
        if terminal(&self.data) != terminal(&data) {
            self.changes = Changes::default();
        }
        self.data = data;
        self.read_changes(cx);
        if changed {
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
    pub(crate) fn debug_state(&self) -> serde_json::Value {
        serde_json::json!({
            "says": self.data.agent.as_ref().and_then(says).map(|(title, text)| format!("{title}: {text}")),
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
        // Answer goes to the terminal: one button for it is enough.
        let answers = actions.iter().any(|a| a.act == Act::Answer);
        let buttons = key.map(|key| {
            div().flex().flex_wrap().gap(px(6.)).children(
                actions
                    .iter()
                    .filter(|a| !(answers && a.act == Act::Open))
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
                    view.perform(&key, Act::ReviewTurn, window, cx)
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

    fn agent_body(&self, agent: &AgentEntry) -> Div {
        let p = &self.palette;
        body()
            .children(
                says(agent).map(|(title, text)| self.block(title, self.paragraph(text, p.text))),
            )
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

    fn body(&self, row: &Row) -> Div {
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
                Some(agent) => self.agent_body(agent),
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

/// What an agent waits to have answered, else what it last said, whole:
/// while it works, that's from the turn before.
fn says(agent: &AgentEntry) -> Option<(&'static str, SharedString)> {
    if agent.need() == Some(AgentNeed::Blocked) {
        return Some(("Question", agent.question()?.into()));
    }
    let said = agent.last_message.clone()?;
    let title = if agent.state == AgentState::Working {
        "Previous message"
    } else {
        "Last message"
    };
    (!said.trim().is_empty()).then_some((title, said))
}

fn body() -> Div {
    div().flex().flex_col().gap(px(18.)).px(px(16.)).py(px(14.))
}

impl Render for ActivityDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let body = self.body(&row);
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

#[cfg(test)]
mod tests {
    use super::super::rows::tests::{agent, workspace};
    use super::*;

    #[test]
    fn an_agent_shows_its_question_or_else_its_last_message_whole() {
        let mut a = agent(1, AgentState::Done, workspace(1, "main", "repo", false));
        assert_eq!(says(&a), None);
        a.last_message = Some("  ".into());
        assert_eq!(says(&a), None);
        let long = format!("Fixed it.\n\n{}", "word ".repeat(400));
        a.last_message = Some(long.clone().into());
        assert_eq!(says(&a), Some(("Last message", long.clone().into())));
        a.state = AgentState::Idle;
        assert_eq!(says(&a), Some(("Last message", long.clone().into())));
        // At work on the next turn, it's the one before's.
        a.state = AgentState::Working;
        assert_eq!(says(&a), Some(("Previous message", long.into())));

        a.state = AgentState::NeedsInput;
        // Nothing said what it asks: no section, and not an old message.
        assert_eq!(says(&a), None);
        a.requested_tool = Some("Bash".into());
        a.asks = Some("cargo test".into());
        assert_eq!(says(&a), Some(("Question", "Bash: cargo test".into())));
    }
}
