//! The list of Agent Activity and the Agents menu (`ActivityContent`), and
//! the bars over and under it (`ActivityBar`).
//!
//! Both draw only what they were last given, never reading a terminal or
//! the workbench, so the view keeps them as drawn while a ring turns or the
//! scrollbar fades. Every row has a fixed height and every text in it gives
//! way by its end, so at any width nothing runs under anything else.

use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, Div, Entity, FontWeight, ListAlignment, ListOffset,
    ListState, MouseButton, Role, SharedString, Stateful, WeakEntity, Window,
};
use impulse_kit::agents::counts::AgentCounts;
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::model::{adjusted_scroll_top_index, diff_hunks};
use super::rows::{
    finished_label, summary_lines, Act, AgentEntry, Mode, RepoScope, Row, RowAction, RowKey,
    SectionKey, EMPTY_TEXT, EMPTY_TITLE, SUMMARY_LINE_HEIGHT,
};
use super::{ActivityRing, ActivityScrollbar, AgentActivityView, Placement, Rings};
use crate::agent_messages::MessageDeliveryStatus;
use crate::context_menu::{MenuSpec, RightClickMenu as _};
use crate::workbench_chrome::{
    chrome_button, diff_stat, hsla, icon, icon_button, row_background, tooltip, ButtonKind,
};

/// The bar over the list, and the menu's under it.
pub(crate) const HEADER_HEIGHT: f32 = 40.;
pub(crate) const FOOTER_HEIGHT: f32 = 32.;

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
        if agent.need().is_none() && agent.state == AgentState::Working {
            self.ring(12., 1.6)
        } else {
            crate::agent_views::agent_glyph(agent.state, 14., &self.palette)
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
            } => self.two_lines(
                row,
                *selected,
                0,
                icon(request.kind.icon(), 14., p.attention).into_any_element(),
                request.title.clone().into(),
                request.requester.clone().into(),
                vec![self.age(age)],
            ),
            Row::Finish { finish, selected } => self.two_lines(
                row,
                *selected,
                0,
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
                let place = match parent {
                    Some(parent) => format!("{} · from {parent}", agent.place()),
                    None => agent.place(),
                };
                let mut trailing = Vec::new();
                if let Some((added, removed)) = agent.workspace.diff_stat {
                    trailing.push(diff_stat(added, removed, p).into_any_element());
                }
                trailing.push(self.age(age));
                self.two_lines(
                    row,
                    *selected,
                    *indent,
                    self.glyph(agent),
                    agent.headline().into(),
                    place.into(),
                    trailing,
                )
            }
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
                    vec![status, self.age(age)],
                )
            }
            Row::Subagent {
                subagent,
                indent,
                duration,
                selected,
            } => {
                let glyph = if subagent.running {
                    self.ring(9., 1.4)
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

    fn age(&self, age: &SharedString) -> AnyElement {
        div()
            .flex_none()
            .text_size(px(11.))
            .text_color(hsla(self.palette.text_tertiary))
            .child(age.clone())
            .into_any_element()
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
        Some(buttons.child(action_button(&key, primary, row.needs_you(), &self.host, p)))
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
        Some(
            div()
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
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
    ) -> AnyElement {
        let p = &self.palette;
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
                            .children(trailing),
                    ),
            )
            .children(self.actions(row, selected))
            .children(self.hover_action(row, selected));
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
            .children(trailing.map(|t| self.age(t)))
            .children(self.hover_action(row, selected));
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
        let tint = if *key == SectionKey::NeedsYou {
            p.attention
        } else {
            p.text_secondary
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
        let inside = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(icon(
                if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                10.,
                p.text_tertiary,
            ))
            .child(line(title.clone(), 11., tint).font_weight(FontWeight::SEMIBOLD))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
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
    pub scope: RepoScope,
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
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .size_full()
            .pl(px(ROW_INSET))
            .pr(px(8.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .children(title.map(|title| {
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
            }))
            .children(s.counts.summary().map(|text| {
                line(
                    text,
                    11.5,
                    if needs { p.attention } else { p.text_secondary },
                )
            }))
            .child(div().flex_1())
            .when(s.repositories > 1, |d| {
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
