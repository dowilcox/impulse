//! Cached virtualized rendering for `AgentActivityView` (`ActivityContent`).
//!
//! Performance invariant:
//! - `ActivityContent::render` reads ONLY its pre-collected `rows`, `counts`,
//!   `filter`, and `repo_scope` (never reading `TerminalView`, `Workbench`, or
//!   `AgentActivityView`), and NEVER attaches `.vertical_scrollbar` inside its
//!   subtree (the scrollbar lives in the sibling `ActivityScrollbar` overlay so
//!   60–144 FPS scrollbar fade/hover frames never bust `kept(&self.content)`!).

use std::path::Path;
use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, AnyElement, App, ClipboardItem, Context, Div, FontWeight, ListAlignment,
    ListOffset, ListState, MouseButton, SharedString, Stateful, WeakEntity, Window,
};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};

use super::model::{
    adjusted_scroll_top_index, diff_hunks, ActivityFilter, ActivityRow, CachedFinishItem,
    FleetAgentEntry, HeaderCounts, HeldDraftEntry, MessageEntry, NeedsInputEntry, RepoScope,
    RowKey, SectionKind, SubagentEntry,
};
use super::{ActivityRing, ActivityScrollbar, AgentActivityView, Rings};
use crate::agent_messages::{self, ActivityWait, MessageDeliveryStatus};
use crate::agent_requests::PendingRequestSummary;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::{chrome_button, hsla, icon, ButtonKind};

/// Fixed height of the Mission Control top bar (used by `ActivityScrollbar` to
/// align its overlay track cleanly below the header).
pub(crate) const HEADER_HEIGHT: f32 = 40.0;

/// Overdraw buffer (in pixels) for the virtualized activity list.
pub(crate) const LIST_OVERDRAW: f32 = 240.0;

pub(crate) struct ActivityContent {
    pub(crate) palette: ChromePalette,
    pub(crate) workbench: WeakEntity<Workbench>,
    pub(crate) host: WeakEntity<AgentActivityView>,
    pub(crate) scrollbar: WeakEntity<ActivityScrollbar>,
    pub(crate) counts: HeaderCounts,
    pub(crate) filter: ActivityFilter,
    pub(crate) repo_scope: RepoScope,
    pub(crate) rows: Rc<Vec<ActivityRow>>,
    pub(crate) list: ListState,
    pub(crate) rings: Rings,
}

impl ActivityContent {
    pub(crate) fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        host: WeakEntity<AgentActivityView>,
        scrollbar: WeakEntity<ActivityScrollbar>,
        list: ListState,
        rings: Rings,
    ) -> Self {
        Self {
            palette,
            workbench,
            host,
            scrollbar,
            counts: HeaderCounts::default(),
            filter: ActivityFilter::All,
            repo_scope: RepoScope::AllWorkspaces,
            rows: Rc::new(Vec::new()),
            list,
            rings,
        }
    }

    pub(crate) fn new_list_state() -> ListState {
        ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW))
    }

    pub(crate) fn apply_update(
        &mut self,
        counts: HeaderCounts,
        filter: ActivityFilter,
        repo_scope: RepoScope,
        rows: Vec<ActivityRow>,
        cx: &mut Context<Self>,
    ) {
        let hunks = diff_hunks(&self.rows, &rows);
        let header_changed =
            self.counts != counts || self.filter != filter || self.repo_scope != repo_scope;
        if !header_changed && hunks.is_empty() {
            return;
        }
        self.counts = counts;
        self.filter = filter;
        self.repo_scope = repo_scope;
        if !hunks.is_empty() {
            let top = self.list.logical_scroll_top();
            let touched_top = hunks.iter().any(|(r, _)| r.contains(&top.item_ix));
            let target_ix =
                touched_top.then(|| adjusted_scroll_top_index(top.item_ix, rows.len(), &hunks));
            // Splice hunks back-to-front so earlier indices never shift and
            // every unchanged row between hunks stays measured in `ListState`!
            for (old_range, new_count) in hunks.into_iter().rev() {
                self.list.splice(old_range, new_count);
            }
            if top.item_ix == 0 && top.offset_in_item <= px(0.) {
                self.list.scroll_to(ListOffset::default());
            } else if let Some(item_ix) = target_ix {
                self.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: top.offset_in_item,
                });
            }
            self.rows = Rc::new(rows);
            let _ = self.scrollbar.update(cx, |_, cx| cx.notify());
        } else {
            self.rows = Rc::new(rows);
        }
        cx.notify();
    }
}

fn focus_pane_or_folder(
    workbench: &WeakEntity<Workbench>,
    pane: &str,
    folder: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    if !pane.is_empty() {
        if let Some(terminal) = agent_messages::terminal_for_pane(pane, cx) {
            let _ = workbench.update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
            return;
        }
    }
    if let Some(folder) = folder.filter(|f| !f.is_empty() && Path::new(f).is_dir()) {
        let path = Path::new(folder).to_path_buf();
        let _ = workbench.update(cx, |w, cx| w.open_workspace(&path, window, cx));
    }
}

fn focus_terminal(
    workbench: &WeakEntity<Workbench>,
    terminal: &WeakEntity<TerminalView>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(terminal) = terminal.upgrade() else {
        return;
    };
    let _ = workbench.update(cx, |w, cx| w.reveal_terminal(&terminal, window, cx));
}

impl Render for ActivityContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rings.borrow_mut().clear();
        let p = &self.palette;
        let counts = &self.counts;
        let active_filter = self.filter;

        let total_subagents = counts.running_subagents + counts.finished_subagents;
        let sub_label = if counts.running_subagents > 0 {
            format!(
                "Subagents · {}/{}",
                counts.running_subagents, total_subagents
            )
        } else {
            format!("Subagents · {total_subagents}")
        };

        let mut header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(HEADER_HEIGHT))
            .px(px(16.))
            .bg(hsla(p.chrome))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .overflow_x_hidden()
            .child(icon("git-fork", 14., p.text_secondary))
            .child(
                div()
                    .mr(px(4.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .text_color(hsla(p.text))
                    .child("Agent Activity"),
            )
            .child(div().flex_1());

        if counts.repo_count > 1 {
            let is_current = self.repo_scope == RepoScope::CurrentRepo;
            let repo_text = if is_current {
                match &counts.current_repo_label {
                    Some(name) => format!("Current Repo · {name}"),
                    None => "Current Repo".into(),
                }
            } else {
                format!("All Workspaces ({})", counts.repo_count)
            };
            let host = self.host.clone();
            header = header
                .child(
                    filter_pill(
                        "act-scope-toggle",
                        repo_text,
                        is_current,
                        if is_current {
                            p.accent
                        } else {
                            p.text_secondary
                        },
                        p,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = host.update(cx, |v, cx| v.toggle_repo_scope(cx));
                    }),
                )
                .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(hsla(p.hairline)));
        }

        header = header
            .child(self.render_filter_button(
                "act-filter-all",
                "All".into(),
                ActivityFilter::All,
                active_filter == ActivityFilter::All,
                p.text_secondary,
            ))
            .child(self.render_filter_button(
                "act-filter-needs-you",
                format!("Needs You · {}", counts.needs_you),
                ActivityFilter::NeedsYou,
                active_filter == ActivityFilter::NeedsYou,
                if counts.needs_you > 0 {
                    p.attention
                } else {
                    p.text_tertiary
                },
            ))
            .child(self.render_filter_button(
                "act-filter-agents",
                format!("Agents · {}", counts.agents),
                ActivityFilter::Agents,
                active_filter == ActivityFilter::Agents,
                if counts.working_agents > 0 {
                    p.working
                } else if counts.agents > 0 {
                    p.text_secondary
                } else {
                    p.text_tertiary
                },
            ))
            .child(self.render_filter_button(
                "act-filter-waits",
                format!("Waits · {}", counts.waits),
                ActivityFilter::Waits,
                active_filter == ActivityFilter::Waits,
                if counts.waits > 0 {
                    p.attention
                } else {
                    p.text_tertiary
                },
            ))
            .child(self.render_filter_button(
                "act-filter-subagents",
                sub_label,
                ActivityFilter::Subagents,
                active_filter == ActivityFilter::Subagents,
                if counts.running_subagents > 0 {
                    p.working
                } else if total_subagents > 0 {
                    p.text_secondary
                } else {
                    p.text_tertiary
                },
            ))
            .child(self.render_filter_button(
                "act-filter-messages",
                format!("Messages · {}", counts.messages),
                ActivityFilter::Messages,
                active_filter == ActivityFilter::Messages,
                if counts.messages > 0 {
                    p.text_secondary
                } else {
                    p.text_tertiary
                },
            ));

        let rows = self.rows.clone();
        let list = gpui_kit::list(
            self.list.clone(),
            cx.processor(move |view, index: usize, _, _| match rows.get(index) {
                Some(row) => view.render_row(row),
                None => div().into_any_element(),
            }),
        )
        .flex_1()
        .size_full();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.content))
            .font_family(crate::workbench::UI_FONT)
            .text_color(hsla(p.text))
            .child(header)
            .child(
                div()
                    .id("agent-activity-scroll")
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
    }
}

impl ActivityContent {
    fn render_filter_button(
        &self,
        id: &'static str,
        label: String,
        target: ActivityFilter,
        active: bool,
        tint: KitRgba,
    ) -> AnyElement {
        let host = self.host.clone();
        filter_pill(id, label, active, tint, &self.palette)
            .on_click(move |_, _, cx| {
                let _ = host.update(cx, |v, cx| v.click_filter(target, cx));
            })
            .into_any_element()
    }

    fn ring_placeholder(&self, size: f32, line_width: f32) -> AnyElement {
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

    fn card_row_frame(
        &self,
        selected: bool,
        is_last: bool,
        is_last_section: bool,
        child: impl IntoElement,
    ) -> AnyElement {
        let p = &self.palette;
        div()
            .w_full()
            .px(px(20.))
            .when(is_last, |d| {
                d.pb(px(if is_last_section { 16. } else { 20. }))
            })
            .child(
                div()
                    .w_full()
                    .max_w(px(880.))
                    .mx_auto()
                    .bg(hsla(if selected {
                        p.selection.opacity(0.32)
                    } else {
                        p.chrome
                    }))
                    .border_l_1()
                    .border_r_1()
                    .when(is_last, |d| d.border_b_1().rounded_b(px(metrics::RADIUS)))
                    .border_color(hsla(if selected {
                        p.accent.opacity(0.75)
                    } else {
                        p.hairline
                    }))
                    .overflow_hidden()
                    .child(child),
            )
            .into_any_element()
    }

    fn render_row(&self, row: &ActivityRow) -> AnyElement {
        let p = &self.palette;
        match row {
            ActivityRow::TopSpacer => div().h(px(16.)).w_full().into_any_element(),
            ActivityRow::SectionHeader {
                section,
                title,
                glyph,
                badge_text,
                collapsed,
                is_last_section,
            } => {
                let sec = *section;
                let host = self.host.clone();
                let header_id = match sec {
                    SectionKind::NeedsYou => "act-sec-needs-you",
                    SectionKind::Agents => "act-sec-agents",
                    SectionKind::Waits => "act-sec-waits",
                    SectionKind::Subagents => "act-sec-subagents",
                    SectionKind::Messages => "act-sec-messages",
                };
                div()
                    .w_full()
                    .px(px(20.))
                    .when(*collapsed, |d| {
                        d.pb(px(if *is_last_section { 16. } else { 20. }))
                    })
                    .child(
                        div()
                            .id(header_id)
                            .w_full()
                            .max_w(px(880.))
                            .mx_auto()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(32.))
                            .px(px(12.))
                            .rounded_t(px(metrics::RADIUS))
                            .when(*collapsed, |d| d.rounded_b(px(metrics::RADIUS)))
                            .border_1()
                            .border_color(hsla(p.hairline))
                            .bg(hsla(p.chrome))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(move |_, _, cx| {
                                let _ = host.update(cx, |v, cx| v.toggle_section(sec, cx));
                            })
                            .child(icon(
                                if *collapsed {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                11.,
                                p.text_tertiary,
                            ))
                            .child(icon(glyph, 12., p.text_secondary))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child(*title),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(hsla(p.raised))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.))
                                    .text_color(hsla(p.text_secondary))
                                    .child(badge_text.clone()),
                            ),
                    )
                    .into_any_element()
            }
            ActivityRow::Empty {
                message,
                is_last_section,
                ..
            } => self.card_row_frame(
                false,
                true,
                *is_last_section,
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(*message),
            ),
            ActivityRow::PendingRequest {
                req,
                age,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_pending_request(
                req,
                age,
                *selected,
                *is_first,
                *is_last,
                *is_last_section,
            ),
            ActivityRow::PendingFinish {
                finish,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => {
                self.render_pending_finish(finish, *selected, *is_first, *is_last, *is_last_section)
            }
            ActivityRow::NeedsInput {
                entry,
                age,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_needs_input(
                entry,
                age,
                *selected,
                *is_first,
                *is_last,
                *is_last_section,
            ),
            ActivityRow::HeldDraft {
                entry,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_held_draft(entry, *selected, *is_first, *is_last, *is_last_section),
            ActivityRow::FleetRepoHeader {
                repo_key,
                repo_name,
                agent_count,
                task_count,
                is_first,
                is_last,
                is_last_section,
            } => self.render_fleet_repo_header(
                repo_key,
                repo_name,
                *agent_count,
                *task_count,
                *is_first,
                *is_last,
                *is_last_section,
            ),
            ActivityRow::FleetAgent {
                entry,
                state_age,
                selected,
                steering,
                is_first,
                is_last,
                is_last_section,
            } => self.render_fleet_agent(
                entry,
                state_age,
                *selected,
                *steering,
                *is_first,
                *is_last,
                *is_last_section,
            ),
            ActivityRow::Wait {
                wait,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_wait(wait, *selected, *is_first, *is_last, *is_last_section),
            ActivityRow::Subagent {
                entry,
                duration_label,
                expanded,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_subagent(
                entry,
                duration_label,
                *expanded,
                *selected,
                *is_first,
                *is_last,
                *is_last_section,
            ),
            ActivityRow::Message {
                msg,
                age,
                expanded,
                selected,
                is_first,
                is_last,
                is_last_section,
            } => self.render_message(
                msg,
                age,
                *expanded,
                *selected,
                *is_first,
                *is_last,
                *is_last_section,
            ),
        }
    }

    fn render_pending_request(
        &self,
        req: &PendingRequestSummary,
        age: &SharedString,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let req_id = req.id;
        let row_key = RowKey::PendingRequest(req_id);
        let host_sel = self.host.clone();
        let review_wb = self.workbench.clone();
        let approve_wb = self.workbench.clone();
        let decline_wb = self.workbench.clone();
        let approve_label = req.approve_label;

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, _, cx| {
                let key = RowKey::PendingRequest(req_id);
                let _ = host_sel.update(cx, |v, cx| v.select_row(key, cx));
            })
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
                                    .child(age.clone()),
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
                action_cluster()
                    .child(
                        chrome_button(
                            row_key.element_id("act-review"),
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
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = review_wb.update(cx, |w, cx| {
                                w.review_agent_request(req_id, window, cx);
                            });
                        }),
                    )
                    .when_some(approve_label, |d, label| {
                        d.child(
                            chrome_button(
                                row_key.element_id("act-approve"),
                                label,
                                None,
                                ButtonKind::Primary,
                                false,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let _ = approve_wb.update(cx, |w, cx| {
                                    w.approve_agent_request(req_id, window, cx);
                                });
                            }),
                        )
                    })
                    .child(
                        chrome_button(
                            row_key.element_id("act-decline"),
                            req.decline_label,
                            None,
                            ButtonKind::Secondary,
                            false,
                            p,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = decline_wb.update(cx, |w, cx| {
                                w.decline_agent_request(req_id, window, cx);
                            });
                        }),
                    ),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    fn render_pending_finish(
        &self,
        finish: &CachedFinishItem,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::PendingFinish(finish.view_id);
        let view_id = finish.view_id;
        let host_sel = self.host.clone();
        let view_open = finish.view.clone();
        let view_land = finish.view.clone();
        let open_wb = self.workbench.clone();
        let land_wb = self.workbench.clone();

        let title = if finish.failed {
            format!("Finish paused · {}", finish.task_name)
        } else if finish.needs_landing_choice {
            format!("Choose landing · {}", finish.task_name)
        } else {
            format!("Ready to finish · {}", finish.task_name)
        };
        let origin = match &finish.requester {
            Some(req) => format!("{req} · {}", finish.repository),
            None => finish.repository.clone(),
        };
        let tint = if finish.failed {
            p.warning
        } else {
            p.attention
        };
        let one_click = finish.one_click_label;

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, _, cx| {
                let _ =
                    host_sel.update(cx, |v, cx| v.select_row(RowKey::PendingFinish(view_id), cx));
            })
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
                            .child(finish.detail.clone()),
                    ),
            )
            .child(
                action_cluster()
                    .child(
                        chrome_button(
                            row_key.element_id("act-fin-open"),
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
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some(view) = view_open.upgrade() {
                                let _ = open_wb.update(cx, |w, cx| {
                                    w.reveal_finish_tab(&view, window, cx);
                                });
                            }
                        }),
                    )
                    .when_some(one_click, |d, label| {
                        d.child(
                            chrome_button(
                                row_key.element_id("act-fin-land"),
                                label,
                                None,
                                ButtonKind::Primary,
                                false,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(view) = view_land.upgrade() {
                                    let _ = land_wb.update(cx, |w, cx| {
                                        w.start_finish_in_background(view, window, cx);
                                    });
                                }
                            }),
                        )
                    }),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    fn render_needs_input(
        &self,
        entry: &NeedsInputEntry,
        age: &SharedString,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::NeedsInput(entry.terminal_id);
        let term_row = entry.terminal.clone();
        let term_go = entry.terminal.clone();
        let term_steer = entry.terminal.clone();
        let term_review = entry.terminal.clone();
        let host_steer = self.host.clone();
        let wb_row = self.workbench.clone();
        let wb_go = self.workbench.clone();
        let wb_review = self.workbench.clone();
        let pane_id = entry.pane_id.clone();
        let agent_name = entry.agent_name.clone();
        let ws_name = entry.workspace_name.clone();
        let root = entry.workspace_root.to_string_lossy().into_owned();
        let trusted = entry.trusted;
        let has_turns = entry.turn_count > 0;
        let summary = entry.status_message.clone().unwrap_or_else(|| {
            if let Some(tool) = &entry.requested_tool {
                format!("Waiting for permission or input to use {tool} in its terminal.")
            } else {
                "Agent is blocked on a prompt or confirmation in its terminal.".into()
            }
        });

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, window, cx| {
                focus_terminal(&wb_row, &term_row, window, cx);
            })
            .child(div().pt(px(2.)).child(crate::agent_views::agent_glyph(
                AgentState::NeedsInput,
                13.,
                p,
            )))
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
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child(format!("{} · Needs input", entry.workspace_name)),
                            )
                            .child(badge(&entry.agent_name, p.text_secondary, p.raised))
                            .child(badge("Needs input", p.attention, p.attention.opacity(0.14)))
                            .when_some(entry.requested_tool.as_ref(), |d, tool| {
                                d.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(hsla(p.attention.opacity(0.12)))
                                        .font_family("JetBrains Mono")
                                        .text_size(px(10.))
                                        .text_color(hsla(p.attention))
                                        .child(tool.clone()),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(age.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(summary),
                    ),
            )
            .child(
                action_cluster()
                    .child(
                        chrome_button(
                            row_key.element_id("act-inp-steer"),
                            "Steer",
                            None,
                            ButtonKind::Secondary,
                            false,
                            p,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let pane_id = pane_id.clone();
                            let target = format!("{agent_name} ({ws_name})");
                            let root = root.clone();
                            let term = term_steer.clone();
                            let _ = host_steer.update(cx, |v, cx| {
                                v.toggle_steer(term, pane_id, target, root, trusted, window, cx);
                            });
                        }),
                    )
                    .when(has_turns, |d| {
                        d.child(
                            chrome_button(
                                row_key.element_id("act-inp-review"),
                                "Review Turn",
                                None,
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(t) = term_review.upgrade() {
                                    let _ = wb_review.update(cx, |w, cx| {
                                        w.review_last_agent_turn(Some(t), window, cx);
                                    });
                                }
                            }),
                        )
                    })
                    .child(
                        chrome_button(
                            row_key.element_id("act-inp-go"),
                            "Go to Terminal",
                            None,
                            ButtonKind::Primary,
                            false,
                            p,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            focus_terminal(&wb_go, &term_go, window, cx);
                        }),
                    ),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    fn render_held_draft(
        &self,
        entry: &HeldDraftEntry,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::HeldDraft(entry.terminal_id);
        let term_row = entry.terminal.clone();
        let term_go = entry.terminal.clone();
        let term_insert = entry.terminal.clone();
        let wb_row = self.workbench.clone();
        let wb_go = self.workbench.clone();
        let host_refresh = self.host.clone();
        let pane_id = entry.pane_id.clone();

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, window, cx| {
                focus_terminal(&wb_row, &term_row, window, cx);
            })
            .child(div().pt(px(2.)).child(icon("inbox", 13., p.attention)))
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
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child(format!("Held message · {}", entry.workspace_name)),
                            )
                            .child(badge(&entry.agent_name, p.text_secondary, p.raised))
                            .child(badge(
                                "Waiting on draft",
                                p.attention,
                                p.attention.opacity(0.14),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(format!(
                                "Queued message from {} is paused while a draft is open.",
                                entry.sender_label
                            )),
                    ),
            )
            .child(
                action_cluster()
                    .child(
                        chrome_button(
                            row_key.element_id("act-held-go"),
                            "Go to Terminal",
                            None,
                            ButtonKind::Secondary,
                            false,
                            p,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            focus_terminal(&wb_go, &term_go, window, cx);
                        }),
                    )
                    .child(
                        chrome_button(
                            row_key.element_id("act-held-insert"),
                            "Insert Held Message",
                            None,
                            ButtonKind::Primary,
                            false,
                            p,
                        )
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if let Some(terminal) = term_insert.upgrade() {
                                let pid = pane_id.clone();
                                terminal.update(cx, |t, cx| {
                                    agent_messages::insert_held(&pid, t, cx);
                                });
                                agent_messages::bump_activity();
                                let _ = host_refresh.update(cx, |v, cx| v.refresh_now(cx));
                            }
                        }),
                    ),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_fleet_repo_header(
        &self,
        repo_key: &str,
        repo_name: &str,
        agent_count: usize,
        task_count: usize,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let meta = if task_count > 0 {
            format!(
                "{agent_count} agent{} · {task_count} task worktree{}",
                plural(agent_count),
                plural(task_count)
            )
        } else {
            format!("{agent_count} agent{}", plural(agent_count))
        };
        let row = div()
            .id(SharedString::from(format!("act-fleet-repo-{repo_key}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(6.))
            .bg(hsla(p.raised.opacity(0.55)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .child(icon("git-fork", 11., p.text_tertiary))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text_secondary))
                    .child(repo_name.to_string()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(format!("· {meta}")),
            );
        self.card_row_frame(false, is_last, is_last_section, row)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_fleet_agent(
        &self,
        entry: &FleetAgentEntry,
        state_age: &SharedString,
        selected: bool,
        steering: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::FleetAgent(entry.terminal_id);
        let term_row = entry.terminal.clone();
        let term_steer = entry.terminal.clone();
        let term_review = entry.terminal.clone();
        let host_steer = self.host.clone();
        let host_overlaps = self.host.clone();
        let wb_row = self.workbench.clone();
        let wb_review = self.workbench.clone();
        let wb_finish = self.workbench.clone();
        let wb_problems = self.workbench.clone();

        let ws_id = entry.workspace_id;
        let pane_id = entry.pane_id.clone();
        let agent_name = entry.agent_name.clone();
        let ws_name = entry.workspace_name.clone();
        let root_str = entry.workspace_root.to_string_lossy().into_owned();
        let trusted = entry.trusted;

        let glyph = if entry.state == AgentState::Working {
            self.ring_placeholder(12., 1.5)
        } else {
            crate::agent_views::agent_glyph(entry.state, 12., p)
        };

        let turn_failed = entry.state == AgentState::Done && entry.turn_ended == Some("failed");
        let state_color = match entry.state {
            AgentState::Working => p.working,
            AgentState::NeedsInput => p.attention,
            AgentState::Done if turn_failed => p.danger,
            AgentState::Done => p.success,
            AgentState::Idle | AgentState::Exited => p.text_tertiary,
        };
        let state_text = match entry.state {
            AgentState::Working => match &entry.last_tool {
                Some(tool) => format!("Working · {tool} · {state_age}"),
                None => format!("Working · {state_age}"),
            },
            AgentState::NeedsInput => match &entry.requested_tool {
                Some(tool) => format!("Needs your input · {tool} · {state_age}"),
                None => format!("Needs your input · {state_age}"),
            },
            AgentState::Done if turn_failed => format!("Failed · {state_age}"),
            _ => format!(
                "{} · {}",
                crate::agent_views::state_label(entry.state),
                state_age
            ),
        };

        let status_line: Option<String> = match (
            &entry.status_message,
            entry.running_subagents,
            &entry.last_turn_message,
        ) {
            (Some(msg), n, _) if n > 0 => {
                Some(format!("{msg} · {n} subagent{} running", plural(n)))
            }
            (Some(msg), _, _) => Some(msg.clone()),
            (None, n, _) if n > 0 => Some(format!("{n} subagent{} running", plural(n))),
            (None, 0, Some(last_msg))
                if matches!(entry.state, AgentState::Done | AgentState::Idle) =>
            {
                Some(last_msg.clone())
            }
            _ => None,
        };

        let indent_px = 12.0 + (entry.depth.min(4) as f32) * 18.0;

        let mut badges_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text))
                    .child(entry.workspace_name.clone()),
            )
            .when(
                !entry.branch.is_empty() && entry.branch != entry.workspace_name,
                |d| {
                    d.child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(hsla(p.raised))
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .text_color(hsla(p.text_secondary))
                            .child(entry.branch.clone()),
                    )
                },
            )
            .child(badge(&entry.agent_name, p.text_secondary, p.raised))
            .when(entry.is_coordinator, |d| {
                d.child(badge("Coordinator", p.accent, p.accent.opacity(0.14)))
            })
            .when_some(entry.parent_label.as_ref(), |d, parent| {
                d.child(badge(&format!("from {parent}"), p.text_tertiary, p.raised))
            })
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(state_color))
                    .child(state_text),
            );

        if entry.turn_count > 0 {
            badges_row = badges_row.child(badge(
                &format!("{} turn{}", entry.turn_count, plural(entry.turn_count)),
                p.text_secondary,
                p.raised,
            ));
        }

        if let Some((added, removed)) = entry.diff_stat {
            badges_row = badges_row.child(render_diff_stat(added, removed, p));
        }

        if entry.overlap_files_count > 0 {
            let count = entry.overlap_files_count;
            let overlap_id = row_key.element_id("act-overlap");
            let overlap_tip = entry.overlap_tooltip.clone();
            badges_row = badges_row.child(
                div()
                    .id(overlap_id)
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(p.warning.opacity(0.14)))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.warning.opacity(0.24))))
                    .when(!overlap_tip.is_empty(), |d| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(overlap_tip.clone())
                                .build(window, cx)
                        })
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = host_overlaps.update(cx, |v, cx| {
                            v.open_overlaps_dialog(ws_id, window, cx);
                        });
                    })
                    .child(icon("triangle-alert", 10., p.warning))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.warning))
                            .child(format!("{count} overlap{}", plural(count))),
                    ),
            );
        }

        if let Some(port_chip) = &entry.ports_chip {
            let ports_tip = entry.ports_tooltip.clone();
            badges_row = badges_row.child(
                div()
                    .id(row_key.element_id("act-ports"))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(p.accent.opacity(0.12)))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(p.accent))
                    .when(!ports_tip.is_empty(), |d| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(ports_tip.clone())
                                .build(window, cx)
                        })
                    })
                    .child(port_chip.clone()),
            );
        }

        if entry.lsp_errors > 0 {
            let errs = entry.lsp_errors;
            let lsp_id = row_key.element_id("act-lsp");
            badges_row = badges_row.child(
                div()
                    .id(lsp_id)
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(p.danger.opacity(0.14)))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.danger.opacity(0.24))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = wb_problems.update(cx, |w, cx| {
                            if let Some(ix) = w.workspaces.iter().position(|ws| ws.id == ws_id) {
                                w.activate_workspace(ix, window, cx);
                            }
                            w.show_problems(window, cx);
                        });
                    })
                    .child(icon("triangle-alert", 10., p.danger))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.danger))
                            .child(format!("{errs} error{}", plural(errs))),
                    ),
            );
        }

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_start()
            .gap(px(8.))
            .pl(px(indent_px))
            .pr(px(12.))
            .py(px(9.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, window, cx| {
                focus_terminal(&wb_row, &term_row, window, cx);
            })
            .when(entry.depth > 0, |d| {
                d.child(
                    div()
                        .pt(px(1.))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child("└"),
                )
            })
            .child(div().pt(px(3.)).child(glyph))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(badges_row)
                    .when_some(status_line, |d, line| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(p.text_secondary))
                                .child(line),
                        )
                    })
                    .when_some(entry.task_brief.clone(), |d, brief| {
                        d.child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child(brief),
                        )
                    }),
            )
            .child(
                action_cluster()
                    .child(
                        chrome_button(
                            row_key.element_id("act-agt-steer"),
                            if steering { "Steering" } else { "Steer" },
                            None,
                            if steering {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Secondary
                            },
                            false,
                            p,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let pane_id = pane_id.clone();
                            let target = format!("{agent_name} ({ws_name})");
                            let root = root_str.clone();
                            let term = term_steer.clone();
                            let _ = host_steer.update(cx, |v, cx| {
                                v.toggle_steer(term, pane_id, target, root, trusted, window, cx);
                            });
                        }),
                    )
                    .when(entry.turn_count > 0, |d| {
                        d.child(
                            chrome_button(
                                row_key.element_id("act-agt-review"),
                                "Review Turn",
                                None,
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(t) = term_review.upgrade() {
                                    let _ = wb_review.update(cx, |w, cx| {
                                        w.review_last_agent_turn(Some(t), window, cx);
                                    });
                                }
                            }),
                        )
                    })
                    .when(entry.is_task, |d| {
                        d.child(
                            chrome_button(
                                row_key.element_id("act-agt-finish"),
                                "Finish Task",
                                None,
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let _ = wb_finish.update(cx, |w, cx| {
                                    let ix = w.workspaces.iter().position(|ws| ws.id == ws_id);
                                    if ix.is_some() {
                                        w.open_finish_task(ix, window, cx);
                                    }
                                });
                            }),
                        )
                    }),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    fn render_wait(
        &self,
        wait: &ActivityWait,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::Wait(wait.wait_id);
        let wait_id = wait.wait_id;
        let host_sel = self.host.clone();
        let wb_from = self.workbench.clone();
        let wb_to = self.workbench.clone();
        let waiter_pane = wait.waiter_pane.clone();
        let target_pane = wait.target_pane.clone();

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, _, cx| {
                let _ = host_sel.update(cx, |v, cx| v.select_row(RowKey::Wait(wait_id), cx));
            })
            .child(self.ring_placeholder(12., 1.5))
            .child(
                pane_chip(row_key.element_id("act-wait-from"), &wait.waiter_label, p)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        focus_pane_or_folder(&wb_from, &waiter_pane, None, window, cx);
                    }),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_tertiary))
                    .child("waiting on"),
            )
            .child(
                pane_chip(row_key.element_id("act-wait-to"), &wait.target_label, p)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        focus_pane_or_folder(&wb_to, &target_pane, None, window, cx);
                    }),
            );
        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_subagent(
        &self,
        sub: &SubagentEntry,
        duration_label: &SharedString,
        expanded: bool,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::Subagent(sub.parent_id, sub.subagent_id.clone());
        let parent_for_row = sub.parent_terminal.clone();
        let parent_for_chip = sub.parent_terminal.clone();
        let host_expand = self.host.clone();
        let wb_row = self.workbench.clone();
        let wb_chip = self.workbench.clone();
        let wb_worktree = self.workbench.clone();

        let has_report = sub.result.as_ref().is_some_and(|r| !r.trim().is_empty());
        let expand_key = (sub.parent_id, sub.subagent_id.clone());

        let glyph = if sub.running {
            self.ring_placeholder(12., 1.5)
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

        let worktree_path = sub.worktree.clone().filter(|_| sub.worktree_exists);
        let report_to_copy = sub.result.clone().filter(|r| !r.is_empty());

        let top_line = div()
            .flex()
            .items_center()
            .gap(px(10.))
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
                            .flex_wrap()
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
                            })
                            .when(sub.worktree.is_some(), |d| {
                                d.child(badge("worktree", p.accent, p.accent.opacity(0.14)))
                            })
                            .when(sub.isolated && sub.worktree.is_none(), |d| {
                                d.child(badge("isolated", p.accent, p.accent.opacity(0.14)))
                            })
                            .when(sub.awaits_report, |d| {
                                d.child(badge(
                                    "awaiting report",
                                    p.attention,
                                    p.attention.opacity(0.14),
                                ))
                            })
                            .when(sub.edits_shared_checkout, |d| {
                                d.child(badge(
                                    "shared checkout",
                                    p.warning,
                                    p.warning.opacity(0.14),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(
                                div()
                                    .id(row_key.element_id("act-sub-parent"))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(hsla(p.text)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        focus_terminal(&wb_chip, &parent_for_chip, window, cx);
                                    })
                                    .child(format!(
                                        "{} · {}",
                                        sub.workspace_name, sub.parent_agent
                                    )),
                            )
                            .child("·")
                            .child(
                                div()
                                    .text_color(hsla(if sub.running {
                                        p.working
                                    } else {
                                        p.text_tertiary
                                    }))
                                    .child(status_text),
                            )
                            .when(has_report, |d| {
                                d.child("·").child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.))
                                        .text_color(hsla(p.accent))
                                        .child(if expanded {
                                            "Hide report"
                                        } else {
                                            "Inspect report"
                                        })
                                        .child(icon(
                                            if expanded {
                                                "chevron-down"
                                            } else {
                                                "chevron-right"
                                            },
                                            10.,
                                            p.accent,
                                        )),
                                )
                            }),
                    ),
            )
            .when(worktree_path.is_some() || report_to_copy.is_some(), |d| {
                d.child(
                    action_cluster()
                        .when_some(worktree_path, |d, folder| {
                            d.child(
                                chrome_button(
                                    row_key.element_id("act-sub-wt"),
                                    "Open Worktree",
                                    None,
                                    ButtonKind::Secondary,
                                    false,
                                    p,
                                )
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let path = Path::new(&folder).to_path_buf();
                                    let _ = wb_worktree.update(cx, |w, cx| {
                                        w.open_workspace(&path, window, cx);
                                    });
                                }),
                            )
                        })
                        .when_some(report_to_copy, |d, report| {
                            d.child(
                                chrome_button(
                                    row_key.element_id("act-sub-copy"),
                                    "Copy Report",
                                    None,
                                    ButtonKind::Secondary,
                                    false,
                                    p,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        report.clone(),
                                    ));
                                }),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_tertiary))
                    .child(duration_label.clone()),
            );

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, window, cx| {
                if has_report {
                    let key = expand_key.clone();
                    let _ = host_expand.update(cx, |v, cx| v.toggle_subagent_expand(key, cx));
                } else {
                    focus_terminal(&wb_row, &parent_for_row, window, cx);
                }
            })
            .child(top_line)
            .when_some(
                sub.result.as_ref().filter(|_| expanded && has_report),
                |d, report| {
                    d.child(
                        div()
                            .ml(px(22.))
                            .p(px(10.))
                            .rounded(px(6.))
                            .bg(hsla(p.content))
                            .border_1()
                            .border_color(hsla(p.hairline))
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_secondary))
                            .child(report.clone()),
                    )
                },
            );

        self.card_row_frame(selected, is_last, is_last_section, row)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_message(
        &self,
        msg: &MessageEntry,
        age: &SharedString,
        expanded: bool,
        selected: bool,
        is_first: bool,
        is_last: bool,
        is_last_section: bool,
    ) -> AnyElement {
        let p = &self.palette;
        let row_key = RowKey::Message(msg.key.clone());
        let msg_key = msg.key.clone();
        let host_toggle = self.host.clone();
        let wb_from = self.workbench.clone();
        let wb_to = self.workbench.clone();

        let sender_pane = msg.sender_pane.clone();
        let sender_folder = msg.sender_folder.clone();
        let target_pane = msg.target_pane.clone();
        let target_folder = msg.target_folder.clone();

        let (fg, bg) = status_colors(&msg.status, p);
        let failure_note = match &msg.status {
            MessageDeliveryStatus::Failed(why) if !why.is_empty() => Some(why.clone()),
            _ => msg.waiting_for.clone(),
        };

        let body_to_show = if expanded {
            &msg.full_body
        } else {
            &msg.body_preview
        };
        let reply_to_show = if expanded {
            msg.full_reply.as_ref().or(msg.reply_preview.as_ref())
        } else {
            msg.reply_preview.as_ref()
        };

        let copy_body = msg.full_body.clone();
        let copy_reply = msg.full_reply.clone().or_else(|| msg.reply_preview.clone());

        let row = div()
            .id(row_key.element_id("act-row"))
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(12.))
            .py(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(p.hover)))
            .when(!is_first, |d| d.border_t_1().border_color(hsla(p.hairline)))
            .on_click(move |_, _, cx| {
                let key = msg_key.clone();
                let _ = host_toggle.update(cx, |v, cx| v.toggle_message_expand(key, cx));
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(icon(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        11.,
                        p.text_tertiary,
                    ))
                    .child(
                        pane_chip(row_key.element_id("act-msg-from"), &msg.sender_label, p)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                focus_pane_or_folder(
                                    &wb_from,
                                    &sender_pane,
                                    sender_folder.as_deref(),
                                    window,
                                    cx,
                                );
                            }),
                    )
                    .child(icon("chevron-right", 11., p.text_tertiary))
                    .child(
                        pane_chip(row_key.element_id("act-msg-to"), &msg.target_label, p)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                focus_pane_or_folder(
                                    &wb_to,
                                    &target_pane,
                                    target_folder.as_deref(),
                                    window,
                                    cx,
                                );
                            }),
                    )
                    .child(badge(msg.status.label(), fg, bg))
                    .when(msg.is_note, |d| {
                        d.child(badge("Note", p.text_tertiary, p.raised))
                    })
                    .when(msg.is_historical, |d| {
                        d.child(badge("Saved", p.text_tertiary, p.raised))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(age.clone()),
                    ),
            )
            .when(!body_to_show.is_empty(), |d| {
                d.child(
                    div()
                        .ml(px(17.))
                        .when(expanded, |b| {
                            b.px(px(8.))
                                .py(px(6.))
                                .rounded(px(6.))
                                .bg(hsla(p.content))
                                .border_1()
                                .border_color(hsla(p.hairline))
                        })
                        .text_size(px(12.))
                        .text_color(hsla(p.text_secondary))
                        .child(body_to_show.clone()),
                )
            })
            .when_some(reply_to_show.cloned(), |d, reply| {
                d.child(
                    div()
                        .ml(px(17.))
                        .mt(px(2.))
                        .pl(px(8.))
                        .when(expanded, |b| {
                            b.py(px(6.))
                                .pr(px(8.))
                                .rounded_r(px(6.))
                                .bg(hsla(p.content))
                        })
                        .border_l_2()
                        .border_color(hsla(p.success.opacity(0.6)))
                        .text_size(px(11.5))
                        .text_color(hsla(p.text_secondary))
                        .child(if expanded {
                            reply
                        } else {
                            format!("Reply: {reply}")
                        }),
                )
            })
            .when_some(failure_note, |d, note| {
                d.child(
                    div()
                        .ml(px(17.))
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(note),
                )
            })
            .when(expanded, |d| {
                d.child(
                    action_cluster()
                        .ml(px(17.))
                        .pt(px(2.))
                        .when(!copy_body.is_empty(), |c| {
                            c.child(
                                chrome_button(
                                    row_key.element_id("act-msg-copy-body"),
                                    "Copy Message",
                                    None,
                                    ButtonKind::Secondary,
                                    false,
                                    p,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_body.clone(),
                                    ));
                                }),
                            )
                        })
                        .when_some(copy_reply, |c, reply_str| {
                            c.child(
                                chrome_button(
                                    row_key.element_id("act-msg-copy-reply"),
                                    "Copy Reply",
                                    None,
                                    ButtonKind::Secondary,
                                    false,
                                    p,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        reply_str.clone(),
                                    ));
                                }),
                            )
                        }),
                )
            });
        self.card_row_frame(selected, is_last, is_last_section, row)
    }
}

fn action_cluster() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn filter_pill(
    id: &'static str,
    label: String,
    active: bool,
    color: KitRgba,
    p: &ChromePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(metrics::RADIUS_SMALL))
        .border_1()
        .border_color(hsla(if active {
            p.accent.opacity(0.8)
        } else {
            KitRgba::new(0., 0., 0., 0.)
        }))
        .bg(hsla(if active {
            p.accent.opacity(0.16)
        } else {
            p.raised
        }))
        .cursor_pointer()
        .hover(|s| {
            s.bg(hsla(if active {
                p.accent.opacity(0.24)
            } else {
                p.hover
            }))
        })
        .text_size(px(11.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .text_color(hsla(if active { p.text } else { color }))
        .child(label)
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

fn pane_chip(id: SharedString, label: &str, p: &ChromePalette) -> Stateful<Div> {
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

fn render_diff_stat(added: usize, removed: usize, p: &ChromePalette) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(hsla(p.raised))
        .font_family("JetBrains Mono")
        .text_size(px(10.))
        .when(added > 0 || removed == 0, |d| {
            d.child(
                div()
                    .text_color(hsla(p.git_added))
                    .child(format!("+{added}")),
            )
        })
        .when(removed > 0, |d| {
            d.child(
                div()
                    .text_color(hsla(p.git_deleted))
                    .child(format!("\u{2212}{removed}")),
            )
        })
        .into_any_element()
}
