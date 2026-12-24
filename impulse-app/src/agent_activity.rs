//! Live Inter-Agent Activity tab (`Surface::AgentActivity`): displays active
//! `WaitGraph` edges, running subagents across all workspaces, and the
//! chronological inter-agent message log, with click-to-focus on either pane.

use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Context, Entity, FocusHandle, FontWeight, MouseButton,
    ScrollHandle, Task, WeakEntity, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use crate::agent_messages::{
    self, ActivityMessage, ActivitySnapshot, ActivityWait, MessageDeliveryStatus,
};
use crate::agent_requests::InboxPendingItem;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::{chrome_button, hsla, icon, ButtonKind};
use crate::workspace::Surface;

/// How often an open Agent Activity view checks for updates and advances ages.
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct SubagentEntry {
    parent_terminal: Entity<TerminalView>,
    parent_agent: String,
    workspace_name: String,
    label: String,
    role: String,
    last_tool: Option<String>,
    running: bool,
    started: Instant,
}

pub struct AgentActivityView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    workbench: WeakEntity<Workbench>,
    scroll: ScrollHandle,
    last_revision: u64,
    _refresh: Option<Task<()>>,
}

impl AgentActivityView {
    pub fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            palette,
            focus: cx.focus_handle(),
            workbench,
            scroll: ScrollHandle::new(),
            last_revision: agent_messages::activity_revision(),
            _refresh: None,
        };
        view.start_refresh(cx);
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn start_refresh(&mut self, cx: &mut Context<Self>) {
        self._refresh = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REFRESH_INTERVAL).await;
            let keep_going = this.update(cx, |view, cx| {
                let rev = agent_messages::activity_revision();
                let has_pending = view
                    .workbench
                    .upgrade()
                    .is_some_and(|w| w.read(cx).pending_request_count(cx) > 0);
                let has_activity = has_pending
                    || !agent_messages::activity_snapshot(cx).messages.is_empty()
                    || !agent_messages::activity_snapshot(cx).waits.is_empty()
                    || !collect_subagents(cx).is_empty();
                if rev != view.last_revision || has_activity {
                    view.last_revision = rev;
                    cx.notify();
                }
            });
            if keep_going.is_err() {
                break;
            }
        }));
    }

    fn focus_pane(&self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = agent_messages::terminal_for_pane(pane, cx) else {
            return;
        };
        let _ = self
            .workbench
            .update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
    }

    fn focus_terminal(
        &self,
        terminal: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self
            .workbench
            .update(cx, |w, cx| w.reveal_terminal(terminal, window, cx));
    }
}

fn collect_subagents(cx: &App) -> Vec<SubagentEntry> {
    let mut entries = Vec::new();
    for (workbench, _) in crate::session::workbenches(cx) {
        let workbench = workbench.read(cx);
        for workspace in &workbench.workspaces {
            let ws_name = workspace.name();
            for terminal in workspace.all_surfaces().filter_map(Surface::terminal) {
                let view = terminal.read(cx);
                let parent_agent = view
                    .agent
                    .agent
                    .as_ref()
                    .map(|a| a.display_name.clone())
                    .unwrap_or_else(|| "Agent".into());
                for sub in view.agent.subagents.all() {
                    entries.push(SubagentEntry {
                        parent_terminal: terminal.clone(),
                        parent_agent: parent_agent.clone(),
                        workspace_name: ws_name.clone(),
                        label: sub.label().to_string(),
                        role: sub.agent_type.clone(),
                        last_tool: sub.last_tool.clone(),
                        running: sub.is_running(),
                        started: sub.started,
                    });
                }
            }
        }
    }
    // Running subagents first, then newest started first.
    entries.sort_by(|a, b| b.running.cmp(&a.running).then(b.started.cmp(&a.started)));
    entries
}

fn system_ago(time: SystemTime) -> String {
    let seconds = SystemTime::now()
        .duration_since(time)
        .unwrap_or_default()
        .as_secs();
    format_elapsed(seconds)
}

fn instant_ago(since: Instant) -> String {
    format_elapsed(since.elapsed().as_secs())
}

fn format_elapsed(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s ago"),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86_399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn status_colors(status: &MessageDeliveryStatus, p: &ChromePalette) -> (KitRgba, KitRgba) {
    match status {
        MessageDeliveryStatus::Replied => (p.success, p.success.opacity(0.14)),
        MessageDeliveryStatus::Delivered | MessageDeliveryStatus::HandedOut => {
            (p.accent, p.accent.opacity(0.14))
        }
        MessageDeliveryStatus::WaitingOnDraft | MessageDeliveryStatus::AwaitingApproval => {
            (p.attention, p.attention.opacity(0.14))
        }
        MessageDeliveryStatus::Queued => (p.working, p.working.opacity(0.14)),
        MessageDeliveryStatus::Declined | MessageDeliveryStatus::Failed(_) => {
            (p.danger, p.danger.opacity(0.14))
        }
    }
}

impl Render for AgentActivityView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let ActivitySnapshot { messages, waits } = agent_messages::activity_snapshot(cx);
        let pending = self
            .workbench
            .upgrade()
            .map(|w| w.read(cx).pending_inbox_items(cx))
            .unwrap_or_default();
        let subagents = collect_subagents(cx);
        let running_subagents = subagents.iter().filter(|s| s.running).count();

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(40.))
            .px(px(16.))
            .bg(hsla(p.chrome))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(icon("git-fork", 14., p.text_secondary))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child("Agent Activity"),
            )
            .child(div().flex_1())
            .child(summary_pill(
                format!("{} pending", pending.len()),
                if pending.is_empty() {
                    p.text_tertiary
                } else {
                    p.attention
                },
                p,
            ))
            .child(summary_pill(
                format!("{} wait{}", waits.len(), plural(waits.len())),
                if waits.is_empty() {
                    p.text_tertiary
                } else {
                    p.attention
                },
                p,
            ))
            .child(summary_pill(
                format!("{running_subagents} subagent{}", plural(running_subagents)),
                if running_subagents == 0 {
                    p.text_tertiary
                } else {
                    p.working
                },
                p,
            ))
            .child(summary_pill(
                format!("{} message{}", messages.len(), plural(messages.len())),
                if messages.is_empty() {
                    p.text_tertiary
                } else {
                    p.text_secondary
                },
                p,
            ));

        let pending_section = self.render_pending(&pending, cx);
        let waits_section = self.render_waits(&waits, cx);
        let subagents_section = self.render_subagents(&subagents, cx);
        let messages_section = self.render_messages(&messages, cx);

        let body = div()
            .id("agent-activity-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(20.))
            .py(px(16.))
            .child(
                div()
                    .w_full()
                    .max_w(px(860.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(pending_section)
                    .child(waits_section)
                    .child(subagents_section)
                    .child(messages_section),
            );

        div()
            .id("agent-activity-view")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.content))
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(p.text))
            .child(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

impl AgentActivityView {
    fn render_pending(&self, pending: &[InboxPendingItem], cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut card = section_card(
            "Pending Approvals & Ready to Finish",
            "bell-dot",
            pending.len(),
            p,
        );
        if pending.is_empty() {
            card = card.child(empty_row(
                "No pending agent approvals or tasks ready to finish.",
                p,
            ));
            return card.into_any_element();
        }
        for (idx, item) in pending.iter().enumerate() {
            match item {
                InboxPendingItem::Request(req) => {
                    let req_id = req.id;
                    let review_wb = self.workbench.clone();
                    let approve_wb = self.workbench.clone();
                    let decline_wb = self.workbench.clone();
                    let approve_label = req.approve_label;
                    let row = div()
                        .id(("act-pending-req", idx))
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .when(idx > 0, |d| d.border_t_1().border_color(hsla(p.hairline)))
                        .child(
                            div()
                                .pt(px(2.))
                                .child(icon(req.kind.icon(), 13., p.attention)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hsla(p.text))
                                                .child(req.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(hsla(p.text_tertiary))
                                                .child(req.requester.clone()),
                                        )
                                        .child(div().flex_1())
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(hsla(p.text_tertiary))
                                                .child(instant_ago(req.created_at)),
                                        ),
                                )
                                .when_some(req.summary.clone(), |d, text| {
                                    d.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(hsla(p.text_secondary))
                                            .child(text),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    chrome_button(
                                        gpui_kit::SharedString::from(format!(
                                            "act-req-review-{idx}"
                                        )),
                                        req.review_label,
                                        None,
                                        if approve_label.is_none() {
                                            ButtonKind::Primary
                                        } else {
                                            ButtonKind::Secondary
                                        },
                                        false,
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        move |_, _, window, cx| {
                                            let _ = review_wb.update(cx, |w, cx| {
                                                w.review_agent_request(req_id, window, cx);
                                            });
                                        },
                                    )),
                                )
                                .when_some(approve_label, |d, label| {
                                    d.child(
                                        chrome_button(
                                            gpui_kit::SharedString::from(format!(
                                                "act-req-approve-{idx}"
                                            )),
                                            label,
                                            None,
                                            ButtonKind::Primary,
                                            false,
                                            p,
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, window, cx| {
                                                let _ = approve_wb.update(cx, |w, cx| {
                                                    w.approve_agent_request(req_id, window, cx);
                                                });
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    chrome_button(
                                        gpui_kit::SharedString::from(format!(
                                            "act-req-decline-{idx}"
                                        )),
                                        req.decline_label,
                                        None,
                                        ButtonKind::Secondary,
                                        false,
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        move |_, _, window, cx| {
                                            let _ = decline_wb.update(cx, |w, cx| {
                                                w.decline_agent_request(req_id, window, cx);
                                            });
                                        },
                                    )),
                                ),
                        );
                    card = card.child(row);
                }
                InboxPendingItem::FinishReady(finish) => {
                    let info = &finish.info;
                    let view_open = finish.view.clone();
                    let view_land = finish.view.clone();
                    let open_wb = self.workbench.clone();
                    let land_wb = self.workbench.clone();
                    let title = if info.failed {
                        format!("Finish paused · {}", info.task_name)
                    } else if info.needs_landing_choice {
                        format!("Choose landing · {}", info.task_name)
                    } else {
                        format!("Ready to finish · {}", info.task_name)
                    };
                    let origin = match &info.requester {
                        Some(req) => format!("{req} · {}", info.repository),
                        None => info.repository.clone(),
                    };
                    let tint = if info.failed { p.warning } else { p.attention };
                    let one_click = info.one_click_label;
                    let row = div()
                        .id(("act-pending-finish", idx))
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .when(idx > 0, |d| d.border_t_1().border_color(hsla(p.hairline)))
                        .child(div().pt(px(2.)).child(icon("flag-checkered", 13., tint)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hsla(p.text))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(hsla(p.text_tertiary))
                                                .child(origin),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(hsla(p.text_secondary))
                                        .child(info.detail.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    chrome_button(
                                        gpui_kit::SharedString::from(format!(
                                            "act-finish-open-{idx}"
                                        )),
                                        "Open Finish",
                                        None,
                                        if one_click.is_none() {
                                            ButtonKind::Primary
                                        } else {
                                            ButtonKind::Secondary
                                        },
                                        false,
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        move |_, _, window, cx| {
                                            let _ = open_wb.update(cx, |w, cx| {
                                                w.reveal_finish_tab(&view_open, window, cx);
                                            });
                                        },
                                    )),
                                )
                                .when_some(one_click, |d, label| {
                                    d.child(
                                        chrome_button(
                                            gpui_kit::SharedString::from(format!(
                                                "act-finish-land-{idx}"
                                            )),
                                            label,
                                            None,
                                            ButtonKind::Primary,
                                            false,
                                            p,
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, window, cx| {
                                                let _ = land_wb.update(cx, |w, cx| {
                                                    w.start_finish_in_background(
                                                        view_land.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ),
                                    )
                                }),
                        );
                    card = card.child(row);
                }
            }
        }
        card.into_any_element()
    }

    fn render_waits(&self, waits: &[ActivityWait], cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut card = section_card("Active Waits", "clock", waits.len(), p);
        if waits.is_empty() {
            card = card.child(empty_row(
                "No agents are currently waiting on another agent.",
                p,
            ));
            return card.into_any_element();
        }
        for (idx, wait) in waits.iter().enumerate() {
            let waiter_pane = wait.waiter_pane.clone();
            let target_pane = wait.target_pane.clone();
            let row = div()
                .id(("act-wait", idx))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .when(idx > 0, |d| d.border_t_1().border_color(hsla(p.hairline)))
                .child(crate::agent_views::working_ring(12., 1.5, p))
                .child(
                    pane_chip(("act-wait-from", idx), &wait.waiter_label, p).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_pane(&waiter_pane, window, cx);
                        }),
                    ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_tertiary))
                        .child("waiting on"),
                )
                .child(
                    pane_chip(("act-wait-to", idx), &wait.target_label, p).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.focus_pane(&target_pane, window, cx);
                        }),
                    ),
                );
            card = card.child(row);
        }
        card.into_any_element()
    }

    fn render_subagents(&self, subagents: &[SubagentEntry], cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let running = subagents.iter().filter(|s| s.running).count();
        let mut card = section_card("Running Subagents", "bot", running, p);
        if subagents.is_empty() {
            card = card.child(empty_row(
                "No subagents have been launched in open workspaces.",
                p,
            ));
            return card.into_any_element();
        }
        for (idx, sub) in subagents.iter().enumerate() {
            let parent = sub.parent_terminal.clone();
            let glyph = if sub.running {
                crate::agent_views::working_ring(12., 1.5, p)
            } else {
                icon("check", 12., p.success).into_any_element()
            };
            let status_text = if sub.running {
                match &sub.last_tool {
                    Some(tool) => format!("Running · {tool}"),
                    None => "Running".into(),
                }
            } else {
                "Finished".into()
            };
            let row = div()
                .id(("act-sub", idx))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(p.hover)))
                .when(idx > 0, |d| d.border_t_1().border_color(hsla(p.hairline)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.focus_terminal(&parent, window, cx);
                    }),
                )
                .child(glyph)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(p.text))
                                        .child(sub.label.clone()),
                                )
                                .when(!sub.role.is_empty() && sub.role != sub.label, |d| {
                                    d.child(badge(&sub.role, p.text_secondary, p.raised))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child(format!("{} · {}", sub.workspace_name, sub.parent_agent))
                                .child("·")
                                .child(
                                    div()
                                        .text_color(hsla(if sub.running {
                                            p.working
                                        } else {
                                            p.text_tertiary
                                        }))
                                        .child(status_text),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(hsla(p.text_tertiary))
                        .child(instant_ago(sub.started)),
                );
            card = card.child(row);
        }
        card.into_any_element()
    }

    fn render_messages(&self, messages: &[ActivityMessage], cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut card = section_card("Inter-Agent Messages", "inbox", messages.len(), p);
        if messages.is_empty() {
            card = card.child(empty_row(
                "No inter-agent messages sent in this session yet.",
                p,
            ));
            return card.into_any_element();
        }
        for (idx, msg) in messages.iter().enumerate() {
            let sender_pane = msg.sender_pane.clone();
            let target_pane = msg.target_pane.clone();
            let (fg, bg) = status_colors(&msg.status, p);
            let failure_note = match &msg.status {
                MessageDeliveryStatus::Failed(why) if !why.is_empty() => Some(why.clone()),
                _ => msg.waiting_for.clone(),
            };
            let row = div()
                .id(("act-msg", idx))
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(12.))
                .py(px(10.))
                .when(idx > 0, |d| d.border_t_1().border_color(hsla(p.hairline)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            pane_chip(("act-msg-from", idx), &msg.sender_label, p).on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.focus_pane(&sender_pane, window, cx);
                                }),
                            ),
                        )
                        .child(icon("chevron-right", 11., p.text_tertiary))
                        .child(
                            pane_chip(("act-msg-to", idx), &msg.target_label, p).on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.focus_pane(&target_pane, window, cx);
                                }),
                            ),
                        )
                        .child(badge(msg.status.label(), fg, bg))
                        .when(msg.is_note, |d| {
                            d.child(badge("Note", p.text_tertiary, p.raised))
                        })
                        .child(div().flex_1())
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(hsla(p.text_tertiary))
                                .child(system_ago(msg.sent)),
                        ),
                )
                .when(!msg.body_preview.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(p.text_secondary))
                            .child(msg.body_preview.clone()),
                    )
                })
                .when_some(msg.reply_preview.clone(), |d, reply| {
                    d.child(
                        div()
                            .mt(px(2.))
                            .pl(px(8.))
                            .border_l_2()
                            .border_color(hsla(p.success.opacity(0.6)))
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(format!("Reply: {reply}")),
                    )
                })
                .when_some(failure_note, |d, note| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(note),
                    )
                });
            card = card.child(row);
        }
        card.into_any_element()
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn summary_pill(label: String, color: KitRgba, p: &ChromePalette) -> AnyElement {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(metrics::RADIUS_SMALL))
        .bg(hsla(p.raised))
        .text_size(px(11.))
        .text_color(hsla(color))
        .child(label)
        .into_any_element()
}

fn badge(label: &str, fg: KitRgba, bg: KitRgba) -> AnyElement {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(hsla(bg))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(fg))
        .child(label.to_string())
        .into_any_element()
}

fn pane_chip(
    id: (&'static str, usize),
    label: &str,
    p: &ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(hsla(p.raised))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(p.hover)))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(p.text))
        .child(label.to_string())
}

fn section_card(
    title: &'static str,
    glyph: &'static str,
    count: usize,
    p: &ChromePalette,
) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(metrics::RADIUS))
        .border_1()
        .border_color(hsla(p.hairline))
        .bg(hsla(p.chrome))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(32.))
                .px(px(12.))
                .border_b_1()
                .border_color(hsla(p.hairline))
                .child(icon(glyph, 12., p.text_secondary))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(p.text))
                        .child(title),
                )
                .child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(hsla(p.raised))
                        .font_family("JetBrains Mono")
                        .text_size(px(10.))
                        .text_color(hsla(p.text_secondary))
                        .child(count.to_string()),
                ),
        )
}

fn empty_row(message: &'static str, p: &ChromePalette) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(12.))
        .text_size(px(11.5))
        .text_color(hsla(p.text_tertiary))
        .child(message)
        .into_any_element()
}

impl Workbench {
    /// Open or reveal the workspace's Agent Activity tab (reusing an existing
    /// tab like `ProblemsView`).
    pub(crate) fn show_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::AgentActivity(view)) =
            self.reveal_tool(|s| matches!(s, Surface::AgentActivity(_)), window, cx)
        {
            view.update(cx, |_, cx| cx.notify());
            return;
        }
        let palette = self.palette.clone();
        let workbench = cx.entity().downgrade();
        let view = cx.new(|cx| AgentActivityView::new(palette, workbench, cx));
        let index = self.active;
        self.add_tab(index, Surface::AgentActivity(view), window, cx);
    }
}
