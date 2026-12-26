//! The list of Agent Activity and the Agents menu (`ActivityContent`), and
//! the bars over and under it (`ActivityBar`).
//!
//! Both draw only what they were last given, never reading a terminal or
//! the workbench, so the view keeps them as drawn while a ring turns or the
//! scrollbar fades. Every row has a fixed height and every text in it gives
//! way by its end, so at any width nothing runs under anything else.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, Div, Entity, FontWeight, ListAlignment, ListOffset,
    ListState, MouseButton, Role, ScrollHandle, SharedString, Stateful, WeakEntity, Window,
};
use impulse_kit::agents::counts::AgentCounts;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::model::{adjusted_scroll_top_index, diff_hunks};
use super::rows::{
    finished_label, header_summary, summary_lines, Act, AgentEntry, AppRunnerEntry, Mode,
    RepoScope, Row, RowAction, RowKey, SectionKey, WorkspaceFilterOption, EMPTY_TEXT, EMPTY_TITLE,
    SUMMARY_LINE_HEIGHT,
};
use super::{ActivityRing, ActivityScrollbar, AgentActivityView, Placement, Rings};
use crate::agents::messages::MessageDeliveryStatus;
use crate::editor::markdown_view::MONO;
use crate::ui::context_menu::{MenuSpec, RightClickMenu as _};
use crate::workbench::chrome::{
    chrome_button, diff_stat, hsla, icon, icon_button, row_background, tooltip, ButtonKind,
};

/// The bar over the list, and the menu's under it.
pub(crate) const HEADER_HEIGHT: f32 = 36.;
pub(crate) const FOOTER_HEIGHT: f32 = 32.;

/// Tabular numerals font feature (`font-variant-numeric: tabular-nums`).
pub(crate) fn tabular_nums() -> gpui_kit::FontFeatures {
    static FEATURES: std::sync::OnceLock<gpui_kit::FontFeatures> = std::sync::OnceLock::new();
    FEATURES
        .get_or_init(|| gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// How far past its edges the list lays rows out.
const LIST_OVERDRAW: f32 = 240.;

/// Before the text of a row, and per step under another one.
const ROW_INSET: f32 = 14.;
const INDENT: f32 = 18.;
const ROW_GROUP: &str = "agent-activity-row";

pub(crate) struct ActivityContent {
    pub(crate) palette: ChromePalette,
    host: WeakEntity<AgentActivityView>,
    scrollbar: WeakEntity<ActivityScrollbar>,
    mode: Mode,
    pub(crate) rows: Rc<Vec<Row>>,
    pub(crate) list: ListState,
    rings: Rings,
}

impl ActivityContent {
    pub(crate) fn new(
        palette: ChromePalette,
        host: WeakEntity<AgentActivityView>,
        scrollbar: WeakEntity<ActivityScrollbar>,
        mode: Mode,
        list: ListState,
        rings: Rings,
    ) -> Self {
        Self {
            palette,
            host,
            scrollbar,
            mode,
            rows: Rc::new(Vec::new()),
            list,
            rings,
        }
    }

    pub(crate) fn new_list_state() -> ListState {
        ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW))
    }

    /// Show `rows`: only what changed is laid out again, and the list stays
    /// where it's scrolled to.
    pub(crate) fn apply(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
        let hunks = diff_hunks(&self.rows, &rows);
        if hunks.is_empty() {
            return;
        }
        let top = self.list.logical_scroll_top();
        let touched_top = hunks.iter().any(|(r, _)| r.contains(&top.item_ix));
        let target =
            touched_top.then(|| adjusted_scroll_top_index(top.item_ix, rows.len(), &hunks));
        // From the end, so earlier places stay right and the rows between
        // two changes keep their measures.
        for (old, count) in hunks.into_iter().rev() {
            self.list.splice(old, count);
        }
        if top.item_ix == 0 && top.offset_in_item <= px(0.) {
            self.list.scroll_to(ListOffset::default());
        } else if let Some(item_ix) = target {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        self.rows = Rc::new(rows);
        let _ = self.scrollbar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The rows' height together.
    pub(crate) fn height(&self) -> f32 {
        self.rows.iter().map(Row::height).sum()
    }

    /// Whether the row at `index` is within what the list shows, also one
    /// that isn't drawn yet.
    pub(crate) fn is_on_show(&self, index: usize) -> bool {
        let above = |n: usize| -> f32 { self.rows.iter().take(n).map(Row::height).sum() };
        let top = self.list.logical_scroll_top();
        let from = above(top.item_ix) + f32::from(top.offset_in_item);
        let shown = f32::from(self.list.viewport_bounds().size.height);
        let (start, end) = (above(index), above(index + 1));
        start >= from - 1. && (shown <= 0. || end <= from + shown + 1.)
    }
}

impl Render for ActivityContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rings.borrow_mut().clear();
        let rows = self.rows.clone();
        let list = gpui_kit::list(
            self.list.clone(),
            cx.processor(move |view, index: usize, _, _| match rows.get(index) {
                Some(row) => view.row(row),
                None => div().into_any_element(),
            }),
        )
        .size_full();
        div()
            .id("agent-activity-list")
            .role(Role::List)
            .aria_label("Agents")
            .size_full()
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(self.palette.text))
            .child(list)
    }
}

/// A line of text that ends in "…" when there's no room.
pub(crate) fn line(text: impl Into<SharedString>, size: f32, color: KitRgba) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(size))
        .text_color(hsla(color))
        .child(text.into())
}

/// `label (M)`: an action with its key, for a tooltip or a menu.
fn with_key(action: &RowAction) -> String {
    let key = match action.key {
        "enter" => "Return".to_string(),
        key => key.to_uppercase(),
    };
    format!("{} ({key})", action.label.trim_end_matches('…'))
}

/// A row's action as a button.
pub(crate) fn action_button(
    key: &RowKey,
    action: &RowAction,
    primary: bool,
    host: &WeakEntity<AgentActivityView>,
    p: &ChromePalette,
) -> Stateful<Div> {
    let (host, key, act) = (host.clone(), key.clone(), action.act);
    chrome_button(
        key.element_id(&format!("act-{act:?}")),
        action.label.clone(),
        None,
        if primary {
            ButtonKind::Primary
        } else {
            ButtonKind::Secondary
        },
        false,
        p,
    )
    .role(Role::Button)
    .aria_label(action.label.clone())
    .aria_keyshortcuts(action.key)
    .tooltip(tooltip(with_key(action)))
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        let _ = host.update(cx, |view, cx| view.perform(&key, act, window, cx));
    })
}

/// Every action of a row, for its right-click menu.
fn action_menu(
    key: &RowKey,
    actions: &[RowAction],
    host: &WeakEntity<AgentActivityView>,
) -> MenuSpec {
    actions.iter().fold(MenuSpec::new(), |menu, action| {
        let (host, key, act) = (host.clone(), key.clone(), action.act);
        menu.item(action.label.clone(), move |window, cx| {
            let _ = host.update(cx, |view, cx| view.perform(&key, act, window, cx));
        })
    })
}

pub(crate) fn status_color(status: &MessageDeliveryStatus, p: &ChromePalette) -> KitRgba {
    match status {
        MessageDeliveryStatus::Replied => p.success,
        MessageDeliveryStatus::Delivered | MessageDeliveryStatus::HandedOut => p.text_tertiary,
        MessageDeliveryStatus::WaitingOnDraft | MessageDeliveryStatus::AwaitingApproval => {
            p.attention
        }
        MessageDeliveryStatus::Queued => p.working,
        MessageDeliveryStatus::Declined | MessageDeliveryStatus::Failed(_) => p.danger,
    }
}

impl ActivityContent {
    /// Where a working ring turns, painted by the layer over the list.
    fn ring(&self, size: f32, line_width: f32) -> AnyElement {
        let rings = self.rings.clone();
        let color = self.palette.working;
        gpui_kit::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                rings.borrow_mut().push(ActivityRing {
                    bounds,
                    mask: window.content_mask(),
                    color,
                    line_width,
                });
            },
        )
        .size(px(size))
        .flex_none()
        .into_any_element()
    }

    pub(crate) fn glyph(&self, agent: &AgentEntry) -> AnyElement {
        if agent.need().is_some() {
            div()
                .size(px(10.))
                .rounded_full()
                .bg(hsla(self.palette.attention))
                .flex_none()
                .into_any_element()
        } else if agent.state == AgentState::Working {
            self.ring(12., 1.6)
        } else if agent.state == AgentState::Done {
            icon("circle-check", 16., self.palette.success).into_any_element()
        } else {
            crate::agents::views::agent_glyph(agent.state, 14., &self.palette)
        }
    }

    fn row(&self, row: &Row) -> AnyElement {
        let p = &self.palette;
        match row {
            Row::End => div().h(px(row.height())).into_any_element(),
            Row::Empty => self.empty(row.height()),
            Row::Section {
                key,
                title,
                count,
                collapsed,
                clearable,
                selected,
            } => self.section(row, key, title, *count, *collapsed, *clearable, *selected),
            Row::Request {
                request,
                age,
                selected,
            } => self.needs_you_card(
                row,
                *selected,
                icon(request.kind.icon(), 14., p.attention).into_any_element(),
                request.title.clone().into(),
                request.requester.clone().into(),
                vec![self.age(age, p.text_tertiary)],
            ),
            Row::Finish { finish, selected } => self.needs_you_card(
                row,
                *selected,
                icon(
                    "flag-checkered",
                    14.,
                    if finish.failed {
                        p.warning
                    } else {
                        p.attention
                    },
                )
                .into_any_element(),
                finish.headline().into(),
                finish.place().into(),
                Vec::new(),
            ),
            Row::Agent {
                agent,
                parent,
                indent,
                age,
                selected,
            } => {
                if agent.need().is_some() {
                    let place = if agent.is_permission_request() {
                        format!("{} · permission", agent.place())
                    } else {
                        agent.place()
                    };
                    let mut trailing = Vec::new();
                    if let Some((added, removed)) = agent.workspace.diff_stat {
                        trailing.push(diff_stat(added, removed, p).into_any_element());
                    }
                    trailing.push(self.age(age, p.text_tertiary));
                    return self.needs_you_card(
                        row,
                        *selected,
                        self.glyph(agent),
                        agent.headline().into(),
                        place.into(),
                        trailing,
                    );
                }
                let place = match parent {
                    Some(parent) => format!("{} · from {parent}", agent.place()),
                    None => agent.place(),
                };
                let mut trailing = Vec::new();
                if let Some((added, removed)) = agent.workspace.diff_stat {
                    trailing.push(diff_stat(added, removed, p).into_any_element());
                }
                let age_color = if agent.state == AgentState::Working {
                    p.working
                } else {
                    p.text_tertiary
                };
                trailing.push(self.age(age, age_color));
                let inline_finish = (agent.state == AgentState::Done && agent.workspace.is_task)
                    .then(|| self.inline_finish_button(agent.terminal));
                let raw_headline = agent.headline();
                let (headline, subtitle) =
                    if agent.state == AgentState::Idle && raw_headline == "Idle" {
                        (place, "Idle".to_string())
                    } else {
                        (raw_headline, place)
                    };
                self.two_lines(
                    row,
                    *selected,
                    *indent,
                    self.glyph(agent),
                    headline.into(),
                    subtitle.into(),
                    trailing,
                    inline_finish,
                )
            }
            Row::AppRunner {
                app,
                indent,
                uptime,
                selected,
            } => self.app_runner_card(row, app, *indent, uptime, *selected),
            Row::Message {
                message,
                age,
                selected,
            } => {
                let status = div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(hsla(status_color(&message.status, p)))
                    .child(message.status.label())
                    .into_any_element();
                self.two_lines(
                    row,
                    *selected,
                    0,
                    icon(
                        if message.is_note {
                            "info"
                        } else {
                            "message-square"
                        },
                        13.,
                        p.text_tertiary,
                    )
                    .into_any_element(),
                    message.body_preview.clone().into(),
                    format!("{} → {}", message.sender_label, message.target_label).into(),
                    vec![status, self.age(age, p.text_tertiary)],
                    None,
                )
            }
            Row::Subagent {
                subagent,
                indent,
                duration,
                selected,
            } => {
                let glyph = if subagent.running {
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(hsla(p.working))
                        .flex_none()
                        .into_any_element()
                } else {
                    icon("check", 10., p.text_tertiary).into_any_element()
                };
                let text = match subagent.last_tool.as_ref().filter(|_| subagent.running) {
                    Some(tool) => format!("{} · {tool}", subagent.label),
                    None => subagent.label.clone(),
                };
                self.one_line(row, *selected, *indent, glyph, text.into(), Some(duration))
            }
            Row::Finished {
                count,
                indent,
                expanded,
                selected,
                ..
            } => {
                let glyph = icon(
                    if *expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    10.,
                    p.text_tertiary,
                );
                self.one_line(
                    row,
                    *selected,
                    *indent,
                    glyph.into_any_element(),
                    finished_label(*count).into(),
                    None,
                )
            }
            Row::Wait {
                wait,
                alone,
                indent,
                selected,
                ..
            } => {
                let text = if *alone {
                    format!("{} waits for {}", wait.waiter_label, wait.target_label)
                } else {
                    format!("Waits for {}", wait.target_label)
                };
                self.one_line(
                    row,
                    *selected,
                    *indent,
                    icon("clock", 10., p.text_tertiary).into_any_element(),
                    text.into(),
                    None,
                )
            }
        }
    }

    fn age(&self, age: &SharedString, color: KitRgba) -> AnyElement {
        div()
            .flex_none()
            .font_family(MONO)
            .font_features(tabular_nums())
            .text_size(px(11.))
            .text_color(hsla(color))
            .child(age.clone())
            .into_any_element()
    }

    /// Inline secondary `Finish` button on finished task rows.
    fn inline_finish_button(&self, terminal: gpui_kit::EntityId) -> AnyElement {
        let p = &self.palette;
        let host = self.host.clone();
        let key = RowKey::Agent(terminal);
        div()
            .id(key.element_id("act-inline-finish"))
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .px(px(9.))
            .rounded(px(metrics::RADIUS - 1.))
            .bg(hsla(p.raised))
            .border_1()
            .border_color(hsla(p.hairline))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(p.text))
            .cursor_pointer()
            .hover(|s| {
                s.bg(hsla(p.raised.opacity(0.9)))
                    .border_color(hsla(p.hairline_strong))
            })
            .role(Role::Button)
            .aria_label("Finish Task")
            .aria_keyshortcuts("f")
            .tooltip(tooltip("Finish Task (F)"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = host.update(cx, |view, cx| {
                    view.perform(&key, Act::FinishTask, window, cx)
                });
            })
            .child("Finish")
            .into_any_element()
    }

    /// Card-styled row wrapper for Needs You and App Runner entries: keeps the
    /// exact fixed `row.height()` while drawing a framed `RADIUS` card instead
    /// of a flat highlight track.
    fn card_frame(
        &self,
        row: &Row,
        selected: bool,
        indent: usize,
        card_bg: KitRgba,
        card_border: KitRgba,
        inside: Div,
    ) -> AnyElement {
        let p = &self.palette;
        let Some(key) = row.key() else {
            return inside.into_any_element();
        };
        let actions = row.actions();
        let (click, hover) = (self.host.clone(), self.host.clone());
        let (click_key, hover_key) = (key.clone(), key.clone());
        let is_menu = self.mode == Mode::Menu;
        let menu_host = self.host.clone();
        let menu_key = key.clone();
        let hover_border = hsla(p.hairline_strong);
        let card = div()
            .flex()
            .items_center()
            .w_full()
            .h_full()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(card_bg))
            .border_1()
            .border_color(hsla(card_border))
            .when(!selected, |d| {
                d.group_hover(ROW_GROUP, move |s| s.border_color(hover_border))
            })
            .child(inside.flex_1().min_w_0());
        let outer = div()
            .id(key.element_id("act-row"))
            .group(ROW_GROUP)
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(row.height()))
            .pl(px(12. + INDENT * indent as f32))
            .pr(px(12.))
            .py(px(3.))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(row.spoken())
            .aria_selected(selected)
            .when(selected, |d| d.aria_active_descendant())
            .when(is_menu, |d| {
                d.on_hover(move |hovered, _, cx| {
                    if *hovered {
                        let _ = hover.update(cx, |view, cx| view.select(hover_key.clone(), cx));
                    }
                })
            })
            .on_click(move |event, window, cx| {
                let twice = event.click_count() > 1;
                let _ = click.update(cx, |view, cx| view.click(&click_key, twice, window, cx));
            })
            .child(card);
        if is_menu {
            return outer.into_any_element();
        }
        outer
            .right_click_menu(move |_, _| action_menu(&menu_key, &actions, &menu_host))
            .into_any_element()
    }

    /// Card-styled Needs You row: selected uses `p.raised` and
    /// `p.hairline_strong` with a primary Answer button; unselected uses
    /// `p.panel` and `p.hairline` (hover `p.hairline_strong`) with a
    /// secondary Answer button.
    fn needs_you_card(
        &self,
        row: &Row,
        selected: bool,
        glyph: AnyElement,
        headline: SharedString,
        place: SharedString,
        trailing: Vec<AnyElement>,
    ) -> AnyElement {
        let p = &self.palette;
        let card_bg = if selected { p.raised } else { p.panel };
        let card_border = if selected {
            p.hairline_strong
        } else {
            p.hairline
        };
        let inside = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(16.))
                    .child(glyph),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(line(headline, 12.5, p.text).font_weight(FontWeight::SEMIBOLD))
                    .children(row.summary().map(|summary| {
                        let lines = summary_lines(&summary);
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .max_h(px(SUMMARY_LINE_HEIGHT * lines as f32))
                            .text_size(px(11.5))
                            .line_height(px(SUMMARY_LINE_HEIGHT))
                            .text_color(hsla(p.text))
                            .text_ellipsis()
                            .line_clamp(lines)
                            .child(summary)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w_0()
                            .child(line(place, 11., p.text_secondary).flex_1())
                            .children(trailing),
                    ),
            )
            .children(self.actions(row, selected));
        self.card_frame(row, selected, 0, card_bg, card_border, inside)
    }

    /// Card-styled live App Runner entry inside a workspace group.
    fn app_runner_card(
        &self,
        row: &Row,
        app: &AppRunnerEntry,
        indent: usize,
        uptime: &SharedString,
        selected: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let card_bg = if selected {
            p.raised
        } else {
            p.panel.opacity(0.60)
        };
        let card_border = if selected {
            p.hairline_strong
        } else {
            p.hairline
        };
        let key = RowKey::AppRunner(app.workspace_id, app.port);
        let open_host = self.host.clone();
        let open_key = key.clone();
        let open_url = app.url();
        let open_btn = icon_button(
            key.element_id("act-open-url"),
            "external-link",
            format!("Open {open_url} in Browser (Return)"),
            22.,
            12.,
            false,
            p,
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let _ = open_host.update(cx, |view, cx| {
                view.perform(&open_key, Act::OpenUrl, window, cx)
            });
        });
        let inside = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(16.))
                    .child(div().size(px(8.)).rounded_full().bg(hsla(p.success))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(line(app.title(), 12.5, p.text).font_weight(FontWeight::MEDIUM))
                    .child(line(app.subtitle(), 11., p.text_secondary)),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(MONO)
                    .font_features(tabular_nums())
                    .text_size(px(11.5))
                    .text_color(hsla(p.success))
                    .child(format!("Running · {uptime}")),
            )
            .child(
                div()
                    .flex_none()
                    .when(!selected, |d| {
                        d.invisible().group_hover(ROW_GROUP, |s| s.visible())
                    })
                    .child(open_btn),
            );
        self.card_frame(row, selected, indent, card_bg, card_border, inside)
    }

    /// What every row but the empty state has: its height, the selection
    /// and hover behind it, clicks, the menu, and what a screen reader
    /// says.
    fn frame(&self, row: &Row, selected: bool, indent: usize, inside: Div) -> AnyElement {
        let p = &self.palette;
        let Some(key) = row.key() else {
            return inside.into_any_element();
        };
        let actions = row.actions();
        let (click, hover) = (self.host.clone(), self.host.clone());
        let (click_key, hover_key) = (key.clone(), key.clone());
        let is_menu = self.mode == Mode::Menu;
        let menu_host = self.host.clone();
        let menu_key = key.clone();
        let row = div()
            .id(key.element_id("act-row"))
            .group(ROW_GROUP)
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(row.height()))
            .pl(px(ROW_INSET + INDENT * indent as f32))
            .pr(px(ROW_INSET))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(row.spoken())
            .aria_selected(selected)
            .when(selected, |d| d.aria_active_descendant())
            .child(row_background(selected, ROW_GROUP, p))
            // The menu's selection follows the pointer, as a menu's does.
            .when(is_menu, |d| {
                d.on_hover(move |hovered, _, cx| {
                    if *hovered {
                        let _ = hover.update(cx, |view, cx| view.select(hover_key.clone(), cx));
                    }
                })
            })
            .on_click(move |event, window, cx| {
                let twice = event.click_count() > 1;
                let _ = click.update(cx, |view, cx| view.click(&click_key, twice, window, cx));
            })
            .child(inside.relative().flex_1().min_w_0());
        // A menu over the Agents menu would take its keyboard and close it.
        if is_menu {
            return row.into_any_element();
        }
        row.right_click_menu(move |_, _| action_menu(&menu_key, &actions, &menu_host))
            .into_any_element()
    }

    /// The main action of a row that needs the user or is selected, beside
    /// its text; the others as icons once it's selected.
    fn actions(&self, row: &Row, selected: bool) -> Option<Div> {
        let key = row.key()?;
        let actions = row.actions();
        let (primary, rest) = actions.split_first()?;
        if !selected && !row.needs_you() {
            return None;
        }
        let p = &self.palette;
        let mut buttons = div().flex().flex_none().items_center().gap(px(2.));
        if selected {
            for action in rest.iter().take(2).rev() {
                let (host, key, act) = (self.host.clone(), key.clone(), action.act);
                buttons = buttons.child(
                    icon_button(
                        key.element_id(&format!("act-{act:?}")),
                        action.icon,
                        with_key(action),
                        22.,
                        12.,
                        false,
                        p,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = host.update(cx, |view, cx| view.perform(&key, act, window, cx));
                    }),
                );
            }
        }
        // Needs You cards use primary styling when selected and secondary when unselected.
        let use_primary = row.needs_you() && selected;
        Some(buttons.child(action_button(&key, primary, use_primary, &self.host, p)))
    }

    /// The main action of a row that's neither: over its end while the
    /// pointer is on it.
    fn hover_action(&self, row: &Row, selected: bool) -> Option<Div> {
        if selected || row.needs_you() {
            return None;
        }
        let key = row.key()?;
        let primary = row.actions().into_iter().next()?;
        let p = &self.palette;
        let row_base = if self.mode == Mode::Menu {
            p.raised
        } else {
            p.content
        };
        let hover_bg = row_base.mix(p.hover, p.hover.a);
        Some(
            div()
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .pl(px(8.))
                .bg(hsla(hover_bg))
                .flex()
                .items_center()
                .invisible()
                .group_hover(ROW_GROUP, |s| s.visible())
                .child(action_button(&key, &primary, false, &self.host, p)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn two_lines(
        &self,
        row: &Row,
        selected: bool,
        indent: usize,
        glyph: AnyElement,
        headline: SharedString,
        place: SharedString,
        trailing: Vec<AnyElement>,
        inline_action: Option<AnyElement>,
    ) -> AnyElement {
        let p = &self.palette;
        let has_inline = inline_action.is_some();
        let hover_action = (!has_inline)
            .then(|| self.hover_action(row, selected))
            .flatten();
        let has_hover_action = hover_action.is_some();
        let inside = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(16.))
                    .child(glyph),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        line(headline, 12.5, p.text)
                            .when(row.needs_you(), |d| d.font_weight(FontWeight::SEMIBOLD)),
                    )
                    .children(row.summary().map(|summary| {
                        let lines = summary_lines(&summary);
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .max_h(px(SUMMARY_LINE_HEIGHT * lines as f32))
                            .text_size(px(11.5))
                            .line_height(px(SUMMARY_LINE_HEIGHT))
                            .text_color(hsla(p.text))
                            .text_ellipsis()
                            .line_clamp(lines)
                            .child(summary)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w_0()
                            .child(line(place, 11., p.text_secondary).flex_1())
                            .when(!trailing.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(8.))
                                        .when(has_hover_action, |d| {
                                            d.group_hover(ROW_GROUP, |s| s.invisible())
                                        })
                                        .children(trailing),
                                )
                            }),
                    ),
            )
            .children(if selected {
                self.actions(row, selected)
                    .map(IntoElement::into_any_element)
            } else {
                inline_action
            })
            .children(hover_action);
        self.frame(row, selected, indent, inside)
    }

    fn one_line(
        &self,
        row: &Row,
        selected: bool,
        indent: usize,
        glyph: AnyElement,
        text: SharedString,
        trailing: Option<&SharedString>,
    ) -> AnyElement {
        let p = &self.palette;
        let hover_action = self.hover_action(row, selected);
        let has_hover_action = hover_action.is_some();
        let inside = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(16.))
                    .child(glyph),
            )
            .child(line(text, 11.5, p.text_secondary).flex_1())
            .children(trailing.map(|t| {
                div()
                    .flex_none()
                    .when(has_hover_action, |d| {
                        d.group_hover(ROW_GROUP, |s| s.invisible())
                    })
                    .child(self.age(t, p.text_tertiary))
            }))
            .children(hover_action);
        self.frame(row, selected, indent, inside)
    }

    #[allow(clippy::too_many_arguments)]
    fn section(
        &self,
        row: &Row,
        key: &SectionKey,
        title: &SharedString,
        count: usize,
        collapsed: bool,
        clearable: bool,
        selected: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let is_needs = *key == SectionKey::NeedsYou;
        let is_workspace = matches!(key, SectionKey::Repository(_));
        let tint = if is_needs {
            p.attention
        } else if is_workspace {
            p.text
        } else {
            p.text_secondary
        };
        let title_size = if is_workspace { 12. } else { 11.5 };
        let count_color = if is_needs {
            p.attention
        } else {
            p.text_tertiary
        };
        let clear = clearable.then(|| {
            let host = self.host.clone();
            chrome_button(
                "act-clear-messages",
                "Clear",
                None,
                ButtonKind::Ghost,
                false,
                p,
            )
            .role(Role::Button)
            .aria_label("Clear finished messages")
            .tooltip(tooltip(
                "Hide finished messages; agents can still read replies (X)",
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = host.update(cx, |view, cx| view.clear_messages(window, cx));
            })
        });
        let is_messages = *key == SectionKey::Messages;
        let inside = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .when(is_messages, |d| {
                d.pt(px(4.)).border_t_1().border_color(hsla(p.hairline))
            })
            .child(icon(
                if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                10.,
                p.text_tertiary,
            ))
            .child(line(title.clone(), title_size, tint).font_weight(FontWeight::SEMIBOLD))
            .child(
                div()
                    .flex_none()
                    .font_family(MONO)
                    .font_features(tabular_nums())
                    .text_size(px(11.))
                    .text_color(hsla(count_color))
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .children(clear);
        self.frame(row, selected, 0, inside)
    }

    fn empty(&self, height: f32) -> AnyElement {
        let p = &self.palette;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .w_full()
            .h(px(height))
            .px(px(24.))
            .text_center()
            .child(icon("bot", 18., p.text_tertiary))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(EMPTY_TITLE),
            )
            .child(
                div()
                    .max_w(px(340.))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_secondary))
                    .child(EMPTY_TEXT),
            )
            .into_any_element()
    }
}

/// What a bar says; drawn again only when it changes.
#[derive(Clone, PartialEq)]
pub(crate) struct BarState {
    pub counts: AgentCounts,
    pub apps_running: usize,
    pub scope: RepoScope,
    pub workspace_filter: Option<u64>,
    pub filter_workspaces: Vec<WorkspaceFilterOption>,
    pub repositories: usize,
    pub current_repo: Option<String>,
    pub hidden_messages: usize,
    pub show_hidden: bool,
    pub placement: Placement,
    /// The keys that open Agent Activity.
    pub shortcut: String,
}

/// The view's header, the menu's header, or the menu's footer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarKind {
    Header,
    Footer,
}

pub(crate) struct ActivityBar {
    pub(crate) kind: BarKind,
    pub(crate) state: BarState,
    pub(crate) palette: ChromePalette,
    pub(crate) host: WeakEntity<AgentActivityView>,
    pub(crate) filter_scroll: ScrollHandle,
    pub(crate) last_filter: Cell<Option<Option<u64>>>,
}

impl ActivityBar {
    pub(crate) fn show(bar: &Entity<Self>, state: &BarState, cx: &mut gpui_kit::App) {
        if bar.read(cx).state != *state {
            bar.update(cx, |bar, cx| {
                bar.state = state.clone();
                cx.notify();
            });
        }
    }

    fn button(
        &self,
        id: &'static str,
        glyph: &str,
        help: String,
        active: bool,
        run: impl Fn(&mut AgentActivityView, &mut Window, &mut Context<AgentActivityView>) + 'static,
    ) -> Stateful<Div> {
        let host = self.host.clone();
        icon_button(id, glyph, help, 24., 13., active, &self.palette).on_click(
            move |_, window, cx| {
                let _ = host.update(cx, |view, cx| run(view, window, cx));
            },
        )
    }

    fn filter_pill(
        &self,
        id: SharedString,
        label: String,
        target: Option<u64>,
        active: bool,
    ) -> Stateful<Div> {
        let p = &self.palette;
        let host = self.host.clone();
        let hover_bg = hsla(p.hover);
        let hover_fg = hsla(p.text);
        let tip = if target.is_none() {
            "Show all workspaces".to_string()
        } else {
            format!("Filter workspace: {label}")
        };
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .max_w(px(140.))
            .px(px(8.))
            .rounded(px(metrics::RADIUS_SMALL))
            .border_1()
            .border_color(if active {
                hsla(p.hairline)
            } else {
                gpui_kit::transparent_black()
            })
            .when(active, |d| d.bg(hsla(p.raised)))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(if active { p.text } else { p.text_secondary }))
            .cursor_pointer()
            .when(!active, |d| {
                d.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            })
            .role(Role::Button)
            .aria_label(format!("Filter workspace: {label}"))
            .aria_toggled(active.into())
            .tooltip(tooltip(tip))
            .on_click(move |_, _, cx| {
                let _ = host.update(cx, |view, cx| view.set_workspace_filter(target, cx));
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
    }

    fn header(&self) -> Div {
        let p = &self.palette;
        let s = &self.state;
        let is_menu = s.placement == Placement::Menu;
        let needs = s.counts.needs_you() > 0;
        // In a pane the tab or the pane's header has the name.
        let title = match s.placement {
            Placement::Menu => Some("Agents"),
            Placement::Full => Some("Agent Activity"),
            Placement::Pinned => None,
        };
        let summary = header_summary(&s.counts, s.apps_running);
        let show_pills = !is_menu && !s.filter_workspaces.is_empty();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .size_full()
            .pl(px(ROW_INSET))
            .pr(px(8.))
            .bg(hsla(p.panel.opacity(0.40)))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .children(title.map(|title| {
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child(title)
            }))
            .children(summary.map(|text| {
                line(
                    text,
                    12.,
                    if needs { p.attention } else { p.text_secondary },
                )
            }))
            .child(div().flex_1())
            .when(show_pills, |d| {
                if self.last_filter.get() != Some(s.workspace_filter) {
                    self.last_filter.set(Some(s.workspace_filter));
                    let active_ix = s
                        .workspace_filter
                        .and_then(|id| {
                            s.filter_workspaces
                                .iter()
                                .position(|ws| ws.id == id)
                                .map(|ix| ix + 1)
                        })
                        .unwrap_or(0);
                    self.filter_scroll.scroll_to_item(active_ix);
                }
                let mut pills = div()
                    .id("act-ws-filter-strip")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.filter_scroll);
                pills = pills.child(self.filter_pill(
                    "act-ws-filter-all".into(),
                    "All".into(),
                    None,
                    s.workspace_filter.is_none(),
                ));
                for ws in &s.filter_workspaces {
                    pills = pills.child(self.filter_pill(
                        format!("act-ws-filter-{}", ws.id).into(),
                        ws.name.clone(),
                        Some(ws.id),
                        s.workspace_filter == Some(ws.id),
                    ));
                }
                d.child(pills)
            })
            .when(s.repositories > 1 && is_menu, |d| {
                let current = s.scope == RepoScope::Current;
                let label = match (&s.current_repo, current) {
                    (Some(name), true) => format!("Only {name}"),
                    _ => "All repositories".to_string(),
                };
                let host = self.host.clone();
                d.child(
                    chrome_button("act-scope", label, None, ButtonKind::Ghost, false, p)
                        .role(Role::Button)
                        .aria_label("Repositories listed")
                        .tooltip(tooltip(if current {
                            "List the agents of every open repository (S)"
                        } else {
                            "List only this repository's agents, and what needs you anywhere (S)"
                        }))
                        .on_click(move |_, _, cx| {
                            let _ = host.update(cx, |view, cx| view.toggle_scope(cx));
                        }),
                )
            })
            .when(!is_menu && s.hidden_messages > 0, |d| {
                let n = s.hidden_messages;
                let help = if s.show_hidden {
                    "Hide cleared messages and those of archived tasks (Z)".to_string()
                } else {
                    format!("Show {n} cleared messages and those of archived tasks (Z)")
                };
                d.child(self.button(
                    "act-hidden",
                    if s.show_hidden { "eye" } else { "eye-off" },
                    help,
                    s.show_hidden,
                    |view, _, cx| view.toggle_hidden(cx),
                ))
            })
            .when(s.placement == Placement::Full, |d| {
                d.child(self.button(
                    "act-pin-split",
                    "columns-2",
                    "Keep beside this tab, in a split".into(),
                    false,
                    |view, window, cx| view.pin(super::Pin::Split, window, cx),
                ))
                .child(self.button(
                    "act-pin-tab",
                    "pin",
                    "Keep in a tab of its own".into(),
                    false,
                    |view, window, cx| view.pin(super::Pin::Tab, window, cx),
                ))
                .child(self.button(
                    "act-close",
                    "x",
                    "Close (Esc)".into(),
                    false,
                    |view, window, cx| view.close(window, cx),
                ))
            })
            .when(s.placement == Placement::Pinned, |d| {
                d.child(self.button(
                    "act-unpin",
                    "pin-off",
                    "Unpin: show it over the window again".into(),
                    false,
                    |view, window, cx| view.unpin(window, cx),
                ))
            })
    }

    fn footer(&self) -> Div {
        let p = &self.palette;
        let (hooks, full) = (self.host.clone(), self.host.clone());
        let link = |id: &'static str, label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .px(px(6.))
                .py(px(3.))
                .rounded(px(metrics::RADIUS_SMALL))
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(hsla(p.text_secondary))
                .hover(|s| s.bg(hsla(p.hover)).text_color(hsla(p.text)))
                .child(label)
        };
        let open = if self.state.shortcut.is_empty() {
            "Open Agent Activity".to_string()
        } else {
            format!("Open Agent Activity  {}", self.state.shortcut)
        };
        div()
            .flex()
            .items_center()
            .size_full()
            .px(px(8.))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .child(
                link("act-open-full", open)
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(move |_, window, cx| {
                        let _ = full.update(cx, |view, cx| view.expand(None, window, cx));
                    }),
            )
            .child(div().flex_1())
            .child(
                link("act-hooks", "Agent hooks…".into()).on_click(move |_, window, cx| {
                    let _ = hooks.update(cx, |view, cx| view.open_hooks(window, cx));
                }),
            )
    }
}

impl Render for ActivityBar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(self.palette.text))
            .child(match self.kind {
                BarKind::Header => self.header(),
                BarKind::Footer => self.footer(),
            })
    }
}

/// The act a key does on a row, if it has one.
pub(crate) fn act_for_key(row: &Row, key: &str) -> Option<Act> {
    let actions = row.actions();
    // "a" is the main action where nothing has it as its own key.
    actions
        .iter()
        .find(|a| a.key == key)
        .or_else(|| actions.first().filter(|_| key == "a"))
        .map(|a| a.act)
}
