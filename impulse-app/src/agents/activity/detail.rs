//! Beside the list, what the selected row stands for: an agent with what it
//! asks or last said, its last turn's changes, its messages and what its row
//! leaves out; or a request, a finish, a subagent or a message in full.
//!
//! Text only, as it was reported, what agents wrote formatted as Markdown
//! ([`Prose`]). An agent's terminal isn't shown here, so
//! nothing here types into one either: Answer goes to the terminal.

use std::rc::Rc;

use gpui_kit::{
    div, list, prelude::*, px, relative, AnyElement, Context, Div, EntityId, FontWeight,
    ListAlignment, ListOffset, ListState, Role, SharedString, Task, WeakEntity, Window,
};
use impulse_git::types::FileChange;
use impulse_kit::agents::counts::AgentNeed;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::prose::{self, Prose};
use super::render::{action_button, line, status_color, tabular_nums};
use super::rows::{Act, AgentEntry, AppRunnerEntry, Row, RowKey, SubagentEntry};
use super::{ActivityScrollbar, AgentActivityView};
use crate::editor::markdown_view::{MarkdownColors, MONO};
use crate::workbench::chrome::{diff_stat, hsla, icon, icon_button, tooltip};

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
    scrollbar: WeakEntity<ActivityScrollbar>,
    /// Where its head ends in the window, for the toasts to stay below.
    bottom: Rc<std::cell::Cell<f32>>,
    data: DetailData,
    /// A back button, as the list isn't beside it.
    narrow: bool,
    /// The arrow keys scroll it.
    active: bool,
    /// Under the head, and the rows of its list.
    pieces: Vec<Piece>,
    list: ListState,
    changes: Changes,
}

/// A row of the detail's list.
#[derive(Clone, PartialEq)]
enum Piece {
    /// Over a text an agent wrote.
    Heading(&'static str),
    /// A part of that text.
    Prose(Rc<Prose>, usize),
    /// Everything else, in one.
    Rest,
}

/// Rows are measured this far past the edges, once: a page down has to know
/// the heights it passes.
const OVERDRAW: f32 = 2000.;
/// Around the rows, and over a section.
const MARGIN: f32 = 16.;
const SECTION_GAP: f32 = 16.;
const HEADING_GAP: f32 = 6.;

/// What `data` shows, with the texts `old` has parsed already.
fn pieces(data: &DetailData, old: &[Piece]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let write = |pieces: &mut Vec<Piece>, title, text: &str| {
        let parsed = old.iter().find_map(|piece| match piece {
            Piece::Prose(prose, _) if prose.is_of(text) => Some(prose.clone()),
            _ => None,
        });
        let prose = parsed.unwrap_or_else(|| Prose::new(text.to_string().into()));
        pieces.push(Piece::Heading(title));
        pieces.extend((0..prose.parts()).map(|part| Piece::Prose(prose.clone(), part)));
    };
    match (&data.row, &data.agent) {
        (Some(Row::Subagent { subagent, .. }), _) => {
            pieces.push(Piece::Rest);
            if let Some(report) = subagent.result.as_ref().filter(|r| !r.trim().is_empty()) {
                write(&mut pieces, "Report", report);
            }
        }
        (Some(Row::Message { message, .. }), _) => {
            if trouble(message).is_some() {
                pieces.push(Piece::Rest);
            }
            write(&mut pieces, "Message", &message.full_body);
            if let Some(reply) = &message.full_reply {
                write(&mut pieces, "Reply", reply);
            }
        }
        (Some(Row::Request { .. } | Row::Finish { .. } | Row::AppRunner { .. }), _) | (_, None) => {
            pieces.push(Piece::Rest)
        }
        (_, Some(agent)) => {
            if let Some(said @ Says::Message { .. }) = says(agent) {
                write(&mut pieces, said.title(), said.text());
            }
            pieces.push(Piece::Rest);
        }
    }
    pieces
}

impl ActivityDetail {
    pub(crate) fn new_list_state() -> ListState {
        ListState::new(0, ListAlignment::Top, px(OVERDRAW))
    }

    pub(crate) fn new(
        palette: ChromePalette,
        host: WeakEntity<AgentActivityView>,
        bottom: Rc<std::cell::Cell<f32>>,
        list: ListState,
        scrollbar: WeakEntity<ActivityScrollbar>,
    ) -> Self {
        Self {
            palette,
            host,
            scrollbar,
            bottom,
            data: DetailData::default(),
            narrow: false,
            active: false,
            pieces: Vec::new(),
            list,
            changes: Changes::default(),
        }
    }

    pub(crate) fn set_place(&mut self, narrow: bool, active: bool, cx: &mut Context<Self>) {
        if (self.narrow, self.active) != (narrow, active) {
            (self.narrow, self.active) = (narrow, active);
            cx.notify();
        }
    }

    pub(crate) fn show(&mut self, mut data: DetailData, cx: &mut Context<Self>) {
        // Detail never renders `Row::Agent.age`; normalize it so agent age
        // ticks don't rebuild, remeasure, and repaint the detail inspector.
        if let Some(Row::Agent { age, .. }) = &mut data.row {
            *age = gpui_kit::SharedString::default();
        }
        let key = |d: &DetailData| d.row.as_ref().and_then(Row::key);
        let terminal = |d: &DetailData| d.agent.as_ref().map(|a| a.terminal);
        let changed = self.data != data;
        let another = key(&self.data) != key(&data);
        if terminal(&self.data) != terminal(&data) {
            self.changes = Changes::default();
        }
        self.data = data;
        if changed {
            let old = std::mem::take(&mut self.pieces);
            self.pieces = pieces(&self.data, &old);
            let (old, new) = (&old, &self.pieces);
            if another {
                self.list.reset(new.len());
            } else {
                // What's the same stays where it was scrolled.
                let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
                let most = old.len().min(new.len()) - same;
                let ends = old.iter().rev().zip(new.iter().rev()).take(most);
                let end = ends.take_while(|(a, b)| a == b).count();
                self.list
                    .splice(same..old.len() - end, new.len() - end - same);
            }
            self.measure_rest();
        }
        self.read_changes(cx);
        if changed {
            let _ = self.scrollbar.update(cx, |_, cx| cx.notify());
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
        let Some(turn) = crate::agents::checkpoints::last_turn(&agent.pane) else {
            self.changes.files = Rc::new(Vec::new());
            self.changes.read = true;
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
                detail.measure_rest();
                let _ = detail.scrollbar.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        }));
    }

    /// The height of what isn't a text changes with what it says.
    fn measure_rest(&self) {
        if let Some(n) = self.pieces.iter().position(|p| *p == Piece::Rest) {
            self.list.remeasure_items(n..n + 1);
        }
    }

    /// Scroll it by the keyboard; infinitely many pages go to an end.
    pub(crate) fn scroll_by(&mut self, pages: f32, lines: f32, cx: &mut Context<Self>) {
        let page = self.list.viewport_bounds().size.height * 0.85;
        if pages == f32::NEG_INFINITY {
            // By row: the heights far from what's on screen aren't known.
            self.list.scroll_to(ListOffset::default());
        } else if pages == f32::INFINITY {
            self.list.scroll_to_end();
        } else {
            self.list.scroll_by(page * pages + px(40.) * lines);
        }
        let _ = self.scrollbar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_state(&self) -> serde_json::Value {
        serde_json::json!({
            "says": self.data.agent.as_ref().and_then(says)
                .map(|said| format!("{}: {}", said.title(), said.text())),
            "formatted": self.pieces.iter().filter_map(|piece| match piece {
                Piece::Prose(prose, 0) => Some(prose.debug_parts()),
                _ => None,
            }).collect::<Vec<_>>(),
            "scrolled": f32::from(-self.list.scroll_px_offset_for_scrollbar().y),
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
            .overflow_hidden()
            .text_size(px(prose::TEXT))
            .line_height(relative(prose::LINE))
            .text_color(hsla(color))
            .child(text.into())
    }

    fn framed_mono_box(&self, id: &'static str, text: impl Into<SharedString>) -> Div {
        let p = &self.palette;
        div()
            .min_w_0()
            .w_full()
            .overflow_hidden()
            .p(px(12.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(p.chrome))
            .border_1()
            .border_color(hsla(p.hairline))
            .font_family(MONO)
            .font_features(gpui_kit::FontFeatures::disable_ligatures())
            .text_size(px(12.))
            .line_height(relative(prose::LINE))
            .text_color(hsla(p.text))
            .child(
                div()
                    .id(id)
                    .min_w_0()
                    .w_full()
                    .overflow_x_scroll()
                    .child(text.into()),
            )
    }

    /// Row `n` of the list.
    fn piece(&mut self, n: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (Some(piece), Some(row)) = (self.pieces.get(n), &self.data.row) else {
            return div().into_any_element();
        };
        let p = &self.palette;
        let is_last = n + 1 == self.pieces.len();
        if let Piece::Prose(prose, part) = piece {
            let colors = *cx.global::<MarkdownColors>();
            let first_part = *part == 0;
            let last_part = *part + 1 == prose.parts();
            let top_pad = if first_part { 10. } else { prose.gap(*part) };
            let card_slice = div()
                .min_w_0()
                .w_full()
                .overflow_hidden()
                .px(px(12.))
                .pt(px(top_pad))
                .when(last_part, |d| d.pb(px(10.)))
                .bg(hsla(p.chrome))
                .border_l_1()
                .border_r_1()
                .when(first_part, |d| {
                    d.border_t_1().rounded_t(px(metrics::RADIUS))
                })
                .when(last_part, |d| d.border_b_1().rounded_b(px(metrics::RADIUS)))
                .border_color(hsla(p.hairline))
                .child(prose.part(*part, hsla(p.text), colors));
            return div()
                .id(("act-piece", n))
                .w_full()
                .px(px(16.))
                .when(first_part, |d| d.pt(px(HEADING_GAP)))
                .when(is_last, |d| d.pb(px(MARGIN)))
                .child(card_slice)
                .into_any_element();
        }
        let above = match piece {
            _ if n == 0 => MARGIN,
            Piece::Heading(_) | Piece::Rest => SECTION_GAP,
            Piece::Prose(_, _) => unreachable!(),
        };
        let inside = match piece {
            Piece::Heading(title) => self.heading(title),
            Piece::Rest => self.body(row),
            Piece::Prose(_, _) => unreachable!(),
        };
        div()
            .id(("act-piece", n))
            .w_full()
            .px(px(16.))
            .pt(px(above))
            .when(is_last, |d| d.pb(px(MARGIN)))
            .child(inside)
            .into_any_element()
    }

    /// What it's about and what can be done, over the scrolled part.
    fn head(&self, row: &Row, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let (title, under, color) = match (row, &self.data.agent) {
            (Row::AppRunner { app, uptime, .. }, _) => {
                (app.title(), format!("Running · {uptime}"), p.success)
            }
            (
                Row::Subagent {
                    subagent, duration, ..
                },
                _,
            ) => (
                subagent.label.clone(),
                format!("{} · {duration}", subagent_kind(subagent)),
                if subagent.running {
                    p.working
                } else {
                    p.text_secondary
                },
            ),
            (Row::Request { request, age, .. }, _) => (
                request.title.clone(),
                format!("{} · {age}", request.requester),
                p.attention,
            ),
            (Row::Finish { finish, .. }, _) => (
                finish.headline(),
                finish.place(),
                if finish.failed {
                    p.warning
                } else {
                    p.attention
                },
            ),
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
                    None => crate::agents::views::state_label(agent.state).to_string(),
                },
                match agent.need() {
                    Some(_) => p.attention,
                    None if agent.state == AgentState::Working => p.working,
                    None if agent.state == AgentState::Done => p.success,
                    None => p.text_secondary,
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
        let emphasize_first = row.needs_you() || matches!(row, Row::AppRunner { .. });
        let buttons = key.map(|key| {
            div().flex().flex_wrap().gap(px(6.)).children(
                actions
                    .iter()
                    .filter(|a| !(answers && a.act == Act::Open))
                    .enumerate()
                    .map(|(n, action)| {
                        action_button(&key, action, n == 0 && emphasize_first, &self.host, p)
                    }),
            )
        });
        let bottom = self.bottom.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(10.))
            .p(px(16.))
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
                            .child(line(under, 12., color)),
                    ),
            )
            .children(buttons)
    }

    fn changes(&self, agent: &AgentEntry) -> Option<Div> {
        let files = &self.changes.files;
        let p = &self.palette;
        let title = if matches!(agent.state, AgentState::Working | AgentState::NeedsInput) {
            "Changed this turn"
        } else {
            "Changed in the last turn"
        };
        if agent.turn_count == 0 {
            return Some(self.block(title, self.paragraph("No files.", p.text_secondary)));
        }
        if !self.changes.read {
            return Some(self.block(title, self.paragraph("Loading…", p.text_tertiary)));
        }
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
                            .text_ellipsis_start()
                            .font_family(MONO)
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

    fn meta_row(&self, label: &'static str, value: AnyElement) -> Div {
        let p = &self.palette;
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .min_w_0()
            .text_size(px(12.))
            .child(
                div()
                    .flex_none()
                    .w(px(80.))
                    .text_color(hsla(p.text_tertiary))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(MONO)
                    .font_features(tabular_nums())
                    .child(value),
            )
    }

    fn mono_value(&self, text: impl Into<SharedString>, color: KitRgba) -> AnyElement {
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(hsla(color))
            .child(text.into())
            .into_any_element()
    }

    fn mono_path_value(
        &self,
        id: &'static str,
        text: impl Into<SharedString>,
        color: KitRgba,
    ) -> AnyElement {
        let text: SharedString = text.into();
        div()
            .id(id)
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_start()
            .text_color(hsla(color))
            .tooltip(tooltip(text.clone()))
            .child(text)
            .into_any_element()
    }

    /// What the row leaves out, in an aligned 2-column metadata grid.
    fn facts(&self, agent: &AgentEntry) -> Div {
        let p = &self.palette;
        let w = &agent.workspace;
        let mut rows: Vec<Div> = Vec::new();
        if !w.branch.is_empty() {
            let branch: SharedString = w.branch.clone().into();
            rows.push(
                self.meta_row(
                    "Branch",
                    div()
                        .id("act-detail-branch")
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(hsla(p.text))
                        .tooltip(tooltip(branch.clone()))
                        .child(branch)
                        .into_any_element(),
                ),
            );
        }
        rows.push(self.meta_row(
            "Folder",
            self.mono_path_value(
                "act-detail-folder",
                crate::workbench::chrome::abbreviate_home(&w.root.to_string_lossy()),
                p.text,
            ),
        ));
        if !w.listening_ports.is_empty() {
            let mut app_links = div().flex().flex_wrap().gap(px(8.));
            for (ix, lp) in w.listening_ports.iter().enumerate() {
                let port = lp.port;
                let url = format!("http://localhost:{port}");
                let hover_bg = hsla(p.hover);
                app_links = app_links.child(
                    div()
                        .id(("act-detail-app-port", ix))
                        .role(Role::Button)
                        .aria_label(format!("Open {url} in browser"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(4.))
                        .mx(px(-4.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .text_color(hsla(p.success))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .child(format!(":{port} (running)"))
                        .child(icon("external-link", 10., p.success)),
                );
            }
            rows.push(self.meta_row("App", app_links.into_any_element()));
        } else if !w.ports.is_empty() {
            rows.push(self.meta_row("App", self.mono_value(w.ports.clone(), p.success)));
        }
        rows.push(self.meta_row(
            "Turns",
            self.mono_value(agent.turn_count.to_string(), p.text),
        ));
        if w.errors > 0 {
            let s = if w.errors == 1 { "" } else { "s" };
            rows.push(self.meta_row(
                "Problems",
                self.mono_value(format!("{} error{s}", w.errors), p.danger),
            ));
        }
        if w.overlaps > 0 {
            rows.push(self.meta_row(
                "Overlaps",
                self.mono_value(w.overlaps_with.clone(), p.warning),
            ));
        }
        let running = self.data.subagents.iter().filter(|s| s.running).count();
        if !self.data.subagents.is_empty() {
            let finished = self.data.subagents.len() - running;
            rows.push(self.meta_row(
                "Subagents",
                self.mono_value(format!("{running} running, {finished} finished"), p.text),
            ));
        }
        let list = div().flex().flex_col().gap(px(6.)).children(rows);
        self.block("Workspace", list)
    }

    fn app_runner_body(&self, app: &AppRunnerEntry, uptime: &SharedString) -> Div {
        let p = &self.palette;
        let url = app.url();
        let click_url = url.clone();
        let hover_border = hsla(p.hairline_strong);
        let url_box = div()
            .id("act-app-runner-url")
            .role(Role::Button)
            .aria_label(format!("Open {url} in browser"))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .p(px(12.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(p.chrome))
            .border_1()
            .border_color(hsla(p.hairline))
            .cursor_pointer()
            .hover(move |s| s.border_color(hover_border))
            .on_click(move |_, _, cx| cx.open_url(&click_url))
            .child(icon("globe", 13., p.info))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(hsla(p.text))
                    .child(url),
            )
            .child(icon("external-link", 12., p.text_tertiary));
        let mut rows = vec![
            self.meta_row(
                "Workspace",
                self.mono_value(app.workspace_name.clone(), p.text),
            ),
            self.meta_row("Port", self.mono_value(format!(":{}", app.port), p.success)),
        ];
        if !app.process.trim().is_empty() {
            rows.push(self.meta_row("Process", self.mono_value(app.process.clone(), p.text)));
        }
        if app.pid > 0 {
            rows.push(self.meta_row("PID", self.mono_value(app.pid.to_string(), p.text)));
        }
        rows.push(self.meta_row(
            "Status",
            self.mono_value(format!("Running · {uptime}"), p.success),
        ));
        body().child(self.block("URL", url_box)).child(self.block(
            "App Runner",
            div().flex().flex_col().gap(px(6.)).children(rows),
        ))
    }

    fn agent_body(&self, agent: &AgentEntry) -> Div {
        let p = &self.palette;
        body()
            .children(
                says(agent)
                    .filter(|said| matches!(said, Says::Question(_)))
                    .map(|said| {
                        self.block(
                            said.title(),
                            self.framed_mono_box("act-detail-question", said.text().clone()),
                        )
                    }),
            )
            .children(self.changes(agent))
            .children(self.messages())
            .children(
                agent
                    .workspace
                    .brief
                    .as_deref()
                    .map(revealed_lines)
                    .map(|brief| self.block("Task", self.paragraph(brief, p.text))),
            )
            .child(self.facts(agent))
    }

    /// [`Piece::Rest`].
    fn body(&self, row: &Row) -> Div {
        let p = &self.palette;
        match row {
            Row::AppRunner { app, uptime, .. } => self.app_runner_body(app, uptime),
            Row::Request { request, .. } => body()
                .children(request.summary.clone().filter(|s| !s.is_empty()).map(|s| {
                    // Whole, with what would hide in it written out.
                    self.block(
                        "Request",
                        self.framed_mono_box("act-detail-request", revealed_lines(&s)),
                    )
                }))
                .children(request.repository.clone().map(|r| {
                    self.block(
                        "Repository",
                        self.paragraph(crate::workbench::chrome::abbreviate_home(&r), p.text),
                    )
                })),
            Row::Finish { finish, .. } => {
                body().child(self.paragraph(finish.detail.clone(), p.text))
            }
            Row::Subagent { subagent, .. } => self.subagent_body(subagent),
            Row::Message { message, .. } => {
                body().children(trouble(message).map(|why| self.paragraph(why, p.attention)))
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
                    self.paragraph(crate::workbench::chrome::abbreviate_home(&w), p.text),
                )
            }))
    }
}

fn subagent_kind(subagent: &SubagentEntry) -> String {
    if subagent.role.is_empty() {
        format!("Subagent of {}", subagent.parent_name)
    } else {
        format!("{} subagent of {}", subagent.role, subagent.parent_name)
    }
}

#[derive(Debug, PartialEq)]
enum Says {
    /// As it was asked.
    Question(SharedString),
    /// `previous`: from the turn before the one under way.
    Message { text: SharedString, previous: bool },
}

impl Says {
    fn title(&self) -> &'static str {
        match self {
            Says::Question(_) => "Question",
            Says::Message { previous: true, .. } => "Previous message",
            Says::Message { .. } => "Last message",
        }
    }

    fn text(&self) -> &SharedString {
        match self {
            Says::Question(text) | Says::Message { text, .. } => text,
        }
    }
}

/// Reveal hidden/bidi characters line by line while preserving line breaks.
fn revealed_lines(text: &str) -> String {
    text.lines()
        .map(impulse_kit::hidden_text::revealed)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The full text of what an agent is asking, without truncating to a single
/// 200-character preview line, with hidden characters revealed on every line.
fn full_question(agent: &AgentEntry) -> Option<String> {
    let asks = agent
        .asks
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(revealed_lines);
    let tool = agent
        .requested_tool
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(revealed_lines);
    let status = || {
        agent
            .status_message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(revealed_lines)
    };
    match (tool, asks) {
        (Some(tool), Some(asks)) if !asks.starts_with(tool.as_str()) => {
            Some(format!("{tool}: {asks}"))
        }
        (_, Some(asks)) => Some(asks),
        (Some(tool), None) => Some(status().unwrap_or_else(|| format!("Asks to use {tool}"))),
        (None, None) => status(),
    }
}

/// What an agent waits to have answered, else what it last said, whole.
fn says(agent: &AgentEntry) -> Option<Says> {
    if agent.need() == Some(AgentNeed::Blocked) {
        return Some(Says::Question(full_question(agent)?.into()));
    }
    let text = agent.last_message.clone()?;
    let previous = agent.state == AgentState::Working;
    (!text.trim().is_empty()).then_some(Says::Message { text, previous })
}

/// Why a message didn't arrive, or what it waits for.
fn trouble(message: &super::model::MessageEntry) -> Option<String> {
    match &message.status {
        crate::agents::messages::MessageDeliveryStatus::Failed(why) => Some(why.clone()),
        _ => message.waiting_for.clone(),
    }
}

fn body() -> Div {
    div().flex().flex_col().gap(px(SECTION_GAP))
}

impl Render for ActivityDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let row = self.data.row.clone();
        let focus_overlay = (self.active && !self.narrow).then(|| {
            div()
                .absolute()
                .inset_0()
                .border_t_1()
                .border_r_1()
                .border_b_1()
                .border_color(hsla(p.accent.opacity(0.6)))
        });
        let base = div()
            .id("agent-activity-detail")
            .role(Role::Region)
            .aria_label("Details")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(hsla(p.panel.opacity(0.40)))
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(p.text));
        let Some(row) = row.filter(|r| r.key().is_some_and(|k| k.has_detail())) else {
            return base
                .child(
                    div()
                        .flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(hsla(p.text_tertiary))
                        .child("Select a row to see more"),
                )
                .children(focus_overlay);
        };
        let head = self.head(&row, cx);
        base.child(head)
            .child(
                div()
                    .id("agent-activity-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .child(list(self.list.clone(), cx.processor(Self::piece)).size_full()),
            )
            .children(focus_overlay)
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
    fn only_what_an_agent_wrote_is_formatted_and_parsed_once() {
        let mut a = agent(1, AgentState::Done, workspace(1, "main", "repo", false));
        a.last_message = Some("One\n\n- two\n- three".into());
        let mut data = DetailData {
            agent: Some(a),
            ..DetailData::default()
        };
        let first = pieces(&data, &[]);
        assert!(matches!(
            first[..],
            [
                Piece::Heading("Last message"),
                Piece::Prose(_, 0),
                Piece::Prose(_, 1),
                Piece::Prose(_, 2),
                Piece::Rest
            ]
        ));
        assert!(pieces(&data, &first) == first);

        let agent = data.agent.as_mut().unwrap();
        agent.state = AgentState::NeedsInput;
        agent.asks = Some("Run **this**?".into());
        assert!(pieces(&data, &first) == [Piece::Rest]);
    }

    #[test]
    fn an_agent_shows_its_question_or_else_its_last_message_whole() {
        let shown = |a: &AgentEntry| match says(a) {
            Some(said @ Says::Message { .. }) => {
                let title = said.title();
                let Says::Message { text, .. } = said else {
                    unreachable!()
                };
                Some((title, text.to_string()))
            }
            _ => None,
        };
        let mut a = agent(1, AgentState::Done, workspace(1, "main", "repo", false));
        assert_eq!(says(&a), None);
        a.last_message = Some("  ".into());
        assert_eq!(says(&a), None);
        let long = format!("Fixed it.\n\n{}", "word ".repeat(400));
        a.last_message = Some(long.clone().into());
        assert_eq!(shown(&a), Some(("Last message", long.clone())));
        a.state = AgentState::Idle;
        assert_eq!(shown(&a), Some(("Last message", long.clone())));
        // At work on the next turn, it's the one before's.
        a.state = AgentState::Working;
        assert_eq!(shown(&a), Some(("Previous message", long)));

        a.state = AgentState::NeedsInput;
        // Nothing said what it asks: no section, and not an old message.
        assert_eq!(says(&a), None);
        a.requested_tool = Some("Bash".into());
        a.asks = Some("cargo test".into());
        assert_eq!(says(&a), Some(Says::Question("Bash: cargo test".into())));

        // Long multi-line asks are kept in full and hidden chars are revealed.
        let long_ask = format!(
            "line 1 \u{202E}hidden\n{}",
            "cargo test --workspace ".repeat(20)
        );
        a.asks = Some(long_ask.clone());
        let expected = format!(
            "Bash: line 1 \\u{{202E}}hidden\n{}",
            "cargo test --workspace ".repeat(20).trim_end()
        );
        assert_eq!(says(&a), Some(Says::Question(expected.into())));

        // Task briefs also reveal hidden characters line by line.
        assert_eq!(
            revealed_lines("First \u{202E}line\nSecond \u{200B}line"),
            "First \\u{202E}line\nSecond \\u{200B}line"
        );
    }

    #[test]
    fn app_runner_detail_uses_rest_piece() {
        let app = AppRunnerEntry {
            workspace_id: 1,
            workspace_name: "trailhead".into(),
            canonical_root: "/repo/trailhead".into(),
            repo_key: "repo".into(),
            repo_name: "trailhead".into(),
            is_task: false,
            requested_from: None,
            port: 3000,
            pid: 1234,
            process: "vite".into(),
            has_agent: true,
            started: std::time::Instant::now(),
        };
        let data = DetailData {
            row: Some(Row::AppRunner {
                app,
                indent: 0,
                uptime: "12m".into(),
                selected: true,
            }),
            ..DetailData::default()
        };
        assert!(pieces(&data, &[]) == [Piece::Rest]);
    }
}
