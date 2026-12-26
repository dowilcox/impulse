//! Tasks in the sidebar (the task parts of the Swift `WorkspacesSection`):
//! a repository's workspaces grouped under its name, a task's "merged"
//! chip and its overlap chip (the files it changes that another workspace
//! of the repository changes too, with a conflict check), its summary in
//! the row's tooltip, and the row's context menu with the task commands.
//! A repository's header collapses its rows (`collapsed_repositories`,
//! saved with the session).

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Entity, FontWeight, Window};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::git::task_overlap::Pair;
use impulse_kit::git::task_registry;

use crate::agent_views::working_ring;
use crate::context_menu::{MenuSpec, RightClickMenu as _};
use crate::tasks;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::{
    chrome_button, diff_stat, drawer_filter_input, hsla, icon, tooltip, tracked, ButtonKind,
};
use crate::workspace::{Kind, Surface, Workspace};

/// A context menu entry: a title and what it does to the workspace (by id),
/// or a separator.
type MenuAction = Rc<dyn Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>)>;

fn action(
    f: impl Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>) + 'static,
) -> Option<MenuAction> {
    Some(Rc::new(f))
}

/// Compact elapsed time label for Working rows in the Workspaces drawer (`"15s"`, `"3m"`, `"1h"`).
pub(crate) fn format_elapsed_compact(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// Pluralized label for running app ports (`"1 app running"`, `"2 apps running"`).
pub(crate) fn apps_running_label(count: usize) -> String {
    if count == 1 {
        "1 app running".into()
    } else {
        format!("{count} apps running")
    }
}

/// Case-insensitive multi-token substring match against a set of candidate text fields.
pub(crate) fn matches_filter_query(query: &str, fields: &[&str]) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lowered_fields: Vec<String> = fields
        .iter()
        .filter(|f| !f.is_empty())
        .map(|f| f.to_lowercase())
        .collect();
    trimmed.split_whitespace().all(|token| {
        let token = token.to_lowercase();
        lowered_fields.iter().any(|field| field.contains(&token))
    })
}

/// Normalize repository groups so any non-task primary workspace comes first
/// in its group, matching the Workspaces drawer's accordion card layout
/// (header = `group[0]`, nested child tasks = `group[1..]`).
pub(crate) fn normalized_groups(items: &[(String, bool)]) -> Vec<Vec<usize>> {
    let indices: Vec<usize> = (0..items.len()).collect();
    let mut groups = impulse_kit::grouped_order::groups(&indices, |&i| items[i].0.as_str());
    for group in &mut groups {
        if let Some(primary_pos) = group.iter().position(|&i| !items[i].1) {
            if primary_pos != 0 {
                let primary = group.remove(primary_pos);
                group.insert(0, primary);
            }
        }
    }
    groups
}

/// Compute the new flat workspace order when moving workspace `index` one slot
/// up (`step == -1`) or down (`step == 1`). Moving a group's header workspace
/// (`pos == 0`) moves the entire group past its neighbor; moving a nested child
/// task (`pos >= 1`) moves only among sibling child tasks inside the group.
pub(crate) fn move_workspace_order(
    items: &[(String, bool)],
    index: usize,
    step: isize,
) -> Option<Vec<usize>> {
    if index >= items.len() || (step != 1 && step != -1) {
        return None;
    }
    let mut groups = normalized_groups(items);
    let group_idx = groups.iter().position(|g| g.contains(&index))?;
    let pos = groups[group_idx].iter().position(|&i| i == index)?;
    if pos == 0 {
        let next_group = group_idx.checked_add_signed(step)?;
        if next_group >= groups.len() {
            return None;
        }
        groups.swap(group_idx, next_group);
    } else {
        let next_pos = pos.checked_add_signed(step)?;
        if next_pos == 0 || next_pos >= groups[group_idx].len() {
            return None;
        }
        groups[group_idx].swap(pos, next_pos);
    }
    Some(groups.into_iter().flatten().collect())
}

/// Compute the new flat workspace order when dropping workspace `from` onto
/// workspace `to`. Cross-group drops move `from`'s whole group to `to`'s group
/// position; same-group drops reorder child tasks while keeping the group's
/// header pinned at position 0.
pub(crate) fn drop_workspace_order(
    items: &[(String, bool)],
    from: usize,
    to: usize,
) -> Option<Vec<usize>> {
    if from == to || from >= items.len() || to >= items.len() {
        return None;
    }
    let mut groups = normalized_groups(items);
    let from_group = groups.iter().position(|g| g.contains(&from))?;
    let to_group = groups.iter().position(|g| g.contains(&to))?;
    if from_group == to_group {
        let from_pos = groups[from_group].iter().position(|&i| i == from)?;
        let to_pos = groups[to_group].iter().position(|&i| i == to)?;
        if from_pos == 0 {
            return None;
        }
        let target_pos = to_pos.max(1);
        if from_pos == target_pos {
            return None;
        }
        let moved = groups[from_group].remove(from_pos);
        groups[from_group].insert(target_pos, moved);
    } else {
        let moved = groups.remove(from_group);
        groups.insert(to_group, moved);
    }
    Some(groups.into_iter().flatten().collect())
}

/// Compute the new flat workspace order when dropping workspace `from` into
/// empty space at the bottom of the workspace list.
pub(crate) fn drop_workspace_at_end_order(
    items: &[(String, bool)],
    from: usize,
) -> Option<Vec<usize>> {
    if from >= items.len() {
        return None;
    }
    let mut groups = normalized_groups(items);
    let from_group = groups.iter().position(|g| g.contains(&from))?;
    let last = groups.len().checked_sub(1)?;
    if from_group == last {
        return None;
    }
    let moved = groups.remove(from_group);
    groups.push(moved);
    Some(groups.into_iter().flatten().collect())
}

/// Pick a concise single-line summary for an agent row in the Workspaces drawer.
pub(crate) fn agent_summary_text(
    asks: Option<&str>,
    requested_tool: Option<&str>,
    status_message: Option<&str>,
    task_summary: Option<&str>,
    tab_title: &str,
    agent_name: &str,
) -> String {
    let first_line = |s: &str| {
        s.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string()
    };
    for candidate in [
        asks,
        status_message,
        requested_tool,
        task_summary,
        Some(tab_title),
        Some(agent_name),
    ]
    .into_iter()
    .flatten()
    {
        let clean = first_line(candidate);
        if !clean.is_empty() {
            return clean;
        }
    }
    agent_name.to_string()
}

/// An agent terminal snapshot rendered inside a Workspace accordion card.
struct DrawerAgent {
    terminal: Entity<TerminalView>,
    agent_name: String,
    state: AgentState,
    needs_you: bool,
    summary: String,
    subagents_running: usize,
    last_tool: Option<String>,
    elapsed_secs: u64,
}

impl Workbench {
    /// Collect live (non-exited) agents in workspace `index` in tab order so
    /// the workspace card matches the titlebar tab strip without jumping as
    /// agent states change.
    fn drawer_agents_in(&self, index: usize, cx: &gpui_kit::App) -> Vec<DrawerAgent> {
        let Some(workspace) = self.workspaces.get(index) else {
            return Vec::new();
        };
        let task_summary = workspace.task.summary.as_deref();
        workspace
            .all_surfaces()
            .filter_map(Surface::terminal)
            .filter_map(|terminal| {
                let view = terminal.read(cx);
                let tracker = &view.agent;
                let agent_name = tracker.agent.as_ref()?.display_name.clone();
                let state = tracker.state().filter(|s| *s != AgentState::Exited)?;
                let held = crate::agent_messages::held_for_draft(&tracker.id).is_some();
                let needs_you = state == AgentState::NeedsInput || held;
                let title = view.display_title();
                let summary = if matches!(state, AgentState::Done | AgentState::Idle) && !needs_you
                {
                    agent_summary_text(
                        tracker.last_turn_message.as_deref(),
                        None,
                        tracker.status_message.as_deref(),
                        None,
                        "",
                        &agent_name,
                    )
                } else {
                    agent_summary_text(
                        tracker.last_permission_detail.as_deref(),
                        tracker.requested_tool(),
                        tracker.status_message.as_deref(),
                        task_summary,
                        &title,
                        &agent_name,
                    )
                };
                Some(DrawerAgent {
                    terminal: terminal.clone(),
                    agent_name,
                    state,
                    needs_you,
                    summary,
                    subagents_running: tracker.subagents.running_count(),
                    last_tool: tracker.last_tool.clone(),
                    elapsed_secs: tracker.machine.since().elapsed().as_secs(),
                })
            })
            .collect()
    }

    /// Total number of listening ports across all workspaces in the window.
    pub(crate) fn total_running_ports(&self) -> usize {
        self.workspaces.iter().map(|w| w.ports.len()).sum()
    }

    /// Drawer header shared by the Workspaces accordion drawer (`WORKSPACES`)
    /// and the Activity Scope drawer (`ACTIVITY SCOPE`).
    fn workspaces_drawer_header(
        &self,
        title: &'static str,
        count: Option<usize>,
        new_task_id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(metrics::DRAWER_HEADER_HEIGHT))
            .px(px(10.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        tracked(title)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(p.text_tertiary)),
                    )
                    .when_some(count, |d, n| {
                        d.child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child(n.to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .id(new_task_id)
                    .role(gpui_kit::Role::Button)
                    .aria_label("New Task")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(22.))
                    .px(px(7.))
                    .rounded(px(metrics::RADIUS - 1.))
                    .bg(hsla(p.raised))
                    .border_1()
                    .border_color(hsla(p.hairline_strong))
                    .hover(|s| s.bg(hsla(p.hover)))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(p.text))
                    .tooltip(tooltip("Create a new worktree task"))
                    .on_click(cx.listener(|w, _, window, cx| w.run_command("new_task", window, cx)))
                    .child(icon("plus", 12., p.accent))
                    .child("New Task"),
            )
            .into_any_element()
    }

    /// Full-width secondary `New Workspace` footer button shared by the
    /// Workspaces and Activity Scope drawers.
    fn new_workspace_footer(&self, button_id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        div()
            .flex_none()
            .p(px(8.))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .bg(hsla(p.panel))
            .child(
                div()
                    .id(button_id)
                    .role(gpui_kit::Role::Button)
                    .aria_label("New Workspace")
                    .w_full()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .rounded(px(metrics::RADIUS))
                    .bg(hsla(p.raised))
                    .border_1()
                    .border_color(hsla(p.hairline_strong))
                    .hover(|s| s.bg(hsla(p.hover)))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(p.text))
                    .tooltip(tooltip("Open Folder as Workspace"))
                    .on_click(
                        cx.listener(|w, _, window, cx| w.run_command("open_workspace", window, cx)),
                    )
                    .child(icon("folder-plus", 13., p.accent))
                    .child("New Workspace"),
            )
            .into_any_element()
    }

    /// Clickable live port pill (`6px` green dot + `:PORT`) shown in workspace cards.
    fn workspace_port_badge(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        workspace: &Workspace,
    ) -> Option<AnyElement> {
        let first = workspace.ports.first()?;
        let p = &self.palette;
        let port = first.port;
        let extra = workspace.ports.len().saturating_sub(1);
        let label = if extra > 0 {
            format!(":{port} +{extra}")
        } else {
            format!(":{port}")
        };
        let help = workspace
            .ports
            .iter()
            .map(|lp| {
                if workspace.is_agent_port(lp.port) {
                    format!(":{} {} (by agent) — click to open", lp.port, lp.process)
                } else {
                    format!(":{} {} — click to open", lp.port, lp.process)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            div()
                .id(id)
                .role(gpui_kit::Role::Button)
                .aria_label(format!("Open localhost port {port}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .h(px(18.))
                .rounded_full()
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .hover(|s| s.bg(hsla(p.hover)))
                .cursor_pointer()
                .tooltip(tooltip(help))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&format!("http://localhost:{port}"));
                })
                .child(div().size(px(6.)).rounded_full().bg(hsla(p.success)))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .text_color(hsla(p.text_secondary))
                        .child(label),
                )
                .into_any_element(),
        )
    }

    /// Collapse/expand chevron button for a workspace accordion card.
    /// When `force_expand` is active (e.g. search filter or sidebar tabs mode),
    /// renders dimmed with no click handler and an explanatory tooltip.
    fn ws_toggle_button(
        &self,
        id: u64,
        collapsed: bool,
        force_expand: bool,
        toggle_key: String,
        force_reason: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        div()
            .id(("ws-toggle", id))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(px(3.))
            .when(force_expand, |d| {
                d.opacity(0.35).tooltip(tooltip(force_reason))
            })
            .when(!force_expand, |d| {
                let label = if collapsed { "Expand" } else { "Collapse" };
                d.role(gpui_kit::Role::Button)
                    .aria_label(label)
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.hover)))
                    .tooltip(tooltip(label))
                    .on_click(cx.listener(move |w, _, _, cx| {
                        cx.stop_propagation();
                        w.toggle_repository(&toggle_key, cx);
                    }))
            })
            .child(icon(
                if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                12.,
                p.text_tertiary,
            ))
            .into_any_element()
    }

    /// Render a single nested agent row inside an expanded workspace card.
    fn drawer_agent_row(
        &self,
        agent: &DrawerAgent,
        extra_chips: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let terminal = agent.terminal.clone();
        let eid = terminal.entity_id().as_u64();
        let is_focused = self
            .focused_surface()
            .and_then(Surface::terminal)
            .is_some_and(|t| t.entity_id() == terminal.entity_id());
        if agent.needs_you {
            let answer_terminal = terminal.clone();
            let needs_tip = format!("{} · waits for answer\n{}", agent.agent_name, agent.summary);
            return div()
                .id(("ws-agent-needs", eid))
                .flex()
                .flex_col()
                .gap(px(5.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(metrics::RADIUS - 1.))
                .border_1()
                .when(is_focused, |d| {
                    d.bg(hsla(p.selection))
                        .border_color(hsla(p.accent.opacity(0.60)))
                })
                .when(!is_focused, |d| {
                    d.bg(hsla(p.panel))
                        .border_color(hsla(p.hairline))
                        .hover(|s| s.border_color(hsla(p.hairline_strong)))
                })
                .cursor_pointer()
                .tooltip(tooltip(needs_tip))
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.reveal_terminal(&terminal, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded_full()
                                .bg(hsla(p.attention)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(agent.summary.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(11.))
                                        .text_color(hsla(p.attention))
                                        .child(format!("{} · waits for answer", agent.agent_name)),
                                )
                                .children(extra_chips),
                        )
                        .child(
                            div()
                                .id(("ws-answer", eid))
                                .role(gpui_kit::Role::Button)
                                .aria_label(format!("Answer {}", agent.agent_name))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(20.))
                                .px(px(8.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .bg(hsla(p.accent))
                                .hover(|s| s.bg(hsla(p.accent.opacity(0.88))))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text_on_accent))
                                .on_click(cx.listener(move |w, _, window, cx| {
                                    cx.stop_propagation();
                                    w.reveal_terminal(&answer_terminal, window, cx);
                                }))
                                .child("Answer"),
                        ),
                )
                .into_any_element();
        }

        if agent.state == AgentState::Working {
            let sub_meta = if agent.subagents_running > 0 {
                format!(
                    "{} · {} subagent{}",
                    agent.agent_name,
                    agent.subagents_running,
                    if agent.subagents_running == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            } else if let Some(tool) = &agent.last_tool {
                format!("{} · {tool}", agent.agent_name)
            } else {
                format!("{} · working", agent.agent_name)
            };
            let elapsed = format_elapsed_compact(agent.elapsed_secs);
            let work_tip = format!("{sub_meta} ({elapsed})\n{}", agent.summary);
            return div()
                .id(("ws-agent-work", eid))
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(6.))
                .py(px(5.))
                .rounded(px(metrics::RADIUS_SMALL))
                .when(is_focused, |d| d.bg(hsla(p.selection)))
                .when(!is_focused, |d| d.hover(|s| s.bg(hsla(p.hover))))
                .cursor_pointer()
                .tooltip(tooltip(work_tip))
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.reveal_terminal(&terminal, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(working_ring(11., 1.5, p))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .text_color(hsla(p.text))
                                .child(agent.summary.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(hsla(p.text_tertiary))
                                .child(elapsed),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pl(px(17.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child(sub_meta),
                        )
                        .children(extra_chips),
                )
                .into_any_element();
        }

        // Idle agent: compact single-line row (avoiding noisy raw terminal
        // titles like `~/Code/impulse: agy - agy` above `Antigravity · idle`).
        if agent.state == AgentState::Idle {
            return div()
                .id(("ws-agent-idle", eid))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(metrics::ROW_HEIGHT))
                .px(px(6.))
                .rounded(px(metrics::RADIUS_SMALL))
                .when(is_focused, |d| d.bg(hsla(p.selection)))
                .when(!is_focused, |d| d.hover(|s| s.bg(hsla(p.hover))))
                .cursor_pointer()
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.reveal_terminal(&terminal, window, cx);
                }))
                .child(icon(
                    "bot",
                    12.,
                    if is_focused {
                        p.accent
                    } else {
                        p.text_tertiary
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .font_weight(if is_focused {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(hsla(if is_focused { p.text } else { p.text_secondary }))
                        .child(agent.agent_name.clone()),
                )
                .children(extra_chips)
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child("idle"),
                )
                .into_any_element();
        }

        // Done agent: compact single-line row when there's no distinct summary,
        // else 2-line preview with the agent's status below.
        let has_distinct_summary = !agent.summary.is_empty() && agent.summary != agent.agent_name;
        if !has_distinct_summary {
            return div()
                .id(("ws-agent-done", eid))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(metrics::ROW_HEIGHT))
                .px(px(6.))
                .rounded(px(metrics::RADIUS_SMALL))
                .when(is_focused, |d| d.bg(hsla(p.selection)))
                .when(!is_focused, |d| d.hover(|s| s.bg(hsla(p.hover))))
                .cursor_pointer()
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.reveal_terminal(&terminal, window, cx);
                }))
                .child(icon("check", 12., p.success))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .font_weight(if is_focused {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(hsla(if is_focused { p.text } else { p.text_secondary }))
                        .child(agent.agent_name.clone()),
                )
                .children(extra_chips)
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(hsla(p.success))
                        .child("finished"),
                )
                .into_any_element();
        }
        let state_text = format!("{} · finished", agent.agent_name);
        div()
            .id(("ws-agent-done", eid))
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(metrics::RADIUS_SMALL))
            .when(is_focused, |d| d.bg(hsla(p.selection)))
            .when(!is_focused, |d| d.hover(|s| s.bg(hsla(p.hover))))
            .cursor_pointer()
            .on_click(cx.listener(move |w, _, window, cx| {
                w.reveal_terminal(&terminal, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(icon("check", 11., p.success))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(hsla(p.text_secondary))
                            .child(agent.summary.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(17.))
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.))
                            .text_color(hsla(p.text_tertiary))
                            .child(state_text),
                    )
                    .children(extra_chips),
            )
            .into_any_element()
    }

    /// Render a child worktree task row inside its repository's accordion card.
    fn drawer_child_task_row(
        &self,
        index: usize,
        group_idx: usize,
        in_group_idx: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let workspace = &self.workspaces[index];
        let id = workspace.id;
        let selected = index == self.active;
        let dragging_self = dragging_workspace_id(cx) == Some(id);
        let drop_color = hsla(p.selection);
        let drop_accent = hsla(p.accent);
        let workbench = cx.entity().downgrade();
        let repo = crate::repository_state::RepositoryStore::summary(&workspace.root, cx);
        let agents = self.drawer_agents_in(index, cx);
        let chips = self.task_chips(index, cx);
        let port_badge = self.workspace_port_badge(("ws-child-port", id), workspace);

        // If a child worktree task has an agent waiting for input, render it as
        // a Needs You card with inline Answer button, preserving drag & menu.
        if let Some(waiting) = agents.iter().find(|a| a.needs_you) {
            let mut card = div()
                .id(("ws-child-task", id))
                .relative()
                .overflow_hidden()
                .rounded(px(metrics::RADIUS - 1.))
                .when(dragging_self, |d| d.opacity(0.35))
                .when(selected, |d| d.bg(hsla(p.selection)))
                .on_drag(
                    DraggedWorkspace {
                        id,
                        group_index: group_idx,
                        in_group_index: in_group_idx,
                    },
                    move |dragged, _, _, cx| {
                        spawn_workspace_drag_preview(
                            &workbench,
                            dragged.id,
                            DragPreviewKind::ChildTask,
                            cx,
                        )
                    },
                )
                .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                    if dragged.id == id
                        || dragged.group_index != group_idx
                        || dragged.in_group_index == 0
                    {
                        return style;
                    }
                    let style = style.bg(drop_color);
                    if dragged.in_group_index < in_group_idx {
                        style.border_b_2().border_color(drop_accent)
                    } else {
                        style.border_t_2().border_color(drop_accent)
                    }
                })
                .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                    cx.stop_propagation();
                    w.drop_workspace(dragged.id, id, cx);
                }))
                .tooltip(tooltip(self.workspace_help(index)))
                .child(self.drawer_agent_row(waiting, chips, cx));
            if let Some(badge) = port_badge {
                card = card.child(div().px(px(8.)).pb(px(4.)).child(badge));
            }
            if selected {
                card = card.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(hsla(p.accent)),
                );
            }
            return card
                .right_click_menu(self.workspace_menu(index, cx))
                .into_any_element();
        }

        // If a child worktree task has a Working agent, show working ring + subagent count + elapsed.
        if let Some(working) = agents.iter().find(|a| a.state == AgentState::Working) {
            let sub_meta = if working.subagents_running > 0 {
                format!(
                    "{} · {} subagent{}",
                    working.agent_name,
                    working.subagents_running,
                    if working.subagents_running == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            } else {
                format!("{} · working", working.agent_name)
            };
            return div()
                .id(("ws-child-task", id))
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(6.))
                .py(px(5.))
                .rounded(px(metrics::RADIUS_SMALL))
                .when(dragging_self, |d| d.opacity(0.35))
                .when(selected, |d| d.bg(hsla(p.selection)))
                .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
                .cursor_pointer()
                .on_click(
                    cx.listener(move |w, _, window, cx| w.activate_workspace(index, window, cx)),
                )
                .on_drag(
                    DraggedWorkspace {
                        id,
                        group_index: group_idx,
                        in_group_index: in_group_idx,
                    },
                    move |dragged, _, _, cx| {
                        spawn_workspace_drag_preview(
                            &workbench,
                            dragged.id,
                            DragPreviewKind::ChildTask,
                            cx,
                        )
                    },
                )
                .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                    if dragged.id == id
                        || dragged.group_index != group_idx
                        || dragged.in_group_index == 0
                    {
                        return style;
                    }
                    let style = style.bg(drop_color);
                    if dragged.in_group_index < in_group_idx {
                        style.border_b_2().border_color(drop_accent)
                    } else {
                        style.border_t_2().border_color(drop_accent)
                    }
                })
                .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                    cx.stop_propagation();
                    w.drop_workspace(dragged.id, id, cx);
                }))
                .tooltip(tooltip(self.workspace_help(index)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(working_ring(11., 1.5, p))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .font_weight(if selected {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(hsla(p.text))
                                .child(workspace.name()),
                        )
                        .children(port_badge)
                        .child(
                            div()
                                .flex_none()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(hsla(p.text_tertiary))
                                .child(format_elapsed_compact(working.elapsed_secs)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .pl(px(17.))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(11.))
                                        .text_color(hsla(p.text_tertiary))
                                        .child(sub_meta),
                                )
                                .children(chips),
                        )
                        .children(
                            repo.as_ref()
                                .filter(|r| r.changed > 0)
                                .map(|r| diff_stat(r.added, r.removed, p)),
                        ),
                )
                .right_click_menu(self.workspace_menu(index, cx))
                .into_any_element();
        }

        // Finished / Idle worktree task row with `check`/`git-branch` icon, diff delta, and inline `Finish` button.
        let has_work = workspace.task.merged
            || agents.iter().any(|a| a.state == AgentState::Done)
            || repo.as_ref().is_some_and(|r| r.changed > 0);
        let can_finish = workspace.task.is_task && !workspace.task.merged && has_work;
        let label = workspace.name();
        div()
            .id(("ws-child-task", id))
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(metrics::RADIUS_SMALL))
            .when(dragging_self, |d| d.opacity(0.35))
            .when(selected, |d| d.bg(hsla(p.selection)))
            .when(!selected, |d| d.hover(|s| s.bg(hsla(p.hover))))
            .cursor_pointer()
            .on_click(cx.listener(move |w, _, window, cx| w.activate_workspace(index, window, cx)))
            .on_drag(
                DraggedWorkspace {
                    id,
                    group_index: group_idx,
                    in_group_index: in_group_idx,
                },
                move |dragged, _, _, cx| {
                    spawn_workspace_drag_preview(
                        &workbench,
                        dragged.id,
                        DragPreviewKind::ChildTask,
                        cx,
                    )
                },
            )
            .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                if dragged.id == id
                    || dragged.group_index != group_idx
                    || dragged.in_group_index == 0
                {
                    return style;
                }
                let style = style.bg(drop_color);
                if dragged.in_group_index < in_group_idx {
                    style.border_b_2().border_color(drop_accent)
                } else {
                    style.border_t_2().border_color(drop_accent)
                }
            })
            .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                cx.stop_propagation();
                w.drop_workspace(dragged.id, id, cx);
            }))
            .tooltip(tooltip(self.workspace_help(index)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(icon(
                        if has_work { "check" } else { "git-branch" },
                        12.,
                        if has_work { p.success } else { p.text_tertiary },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .font_weight(if selected {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(hsla(if selected { p.text } else { p.text_secondary }))
                            .child(label),
                    )
                    .children(port_badge)
                    .children(
                        repo.as_ref()
                            .filter(|r| r.changed > 0)
                            .map(|r| diff_stat(r.added, r.removed, p)),
                    )
                    .when(can_finish, |d| {
                        d.child(
                            div()
                                .id(("ws-finish-task", id))
                                .role(gpui_kit::Role::Button)
                                .aria_label(format!("Finish {}", workspace.name()))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(20.))
                                .px(px(6.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .bg(hsla(p.raised))
                                .border_1()
                                .border_color(hsla(p.hairline_strong))
                                .hover(|s| s.bg(hsla(p.hover)))
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .on_click(cx.listener(move |w, _, window, cx| {
                                    cx.stop_propagation();
                                    w.open_finish_task(Some(index), window, cx);
                                }))
                                .child("Finish"),
                        )
                    }),
            )
            .when(!workspace.branch.is_empty() || !chips.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .pl(px(18.))
                        .min_w_0()
                        .when(!workspace.branch.is_empty(), |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis_middle()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(workspace.branch.clone()),
                            )
                        })
                        .children(chips),
                )
            })
            .right_click_menu(self.workspace_menu(index, cx))
            .into_any_element()
    }

    /// Agent-First Workspaces & Tasks Accordion Drawer (`SidebarPanel::Workspaces`).
    pub(crate) fn workspaces_drawer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let counts = self.agent_counts(cx);
        let total_apps = self.total_running_ports();
        let total_working = counts.working;
        let total_needs_you = counts.needs_you();
        let needs_you_only = self.workspaces_needs_you_only && total_needs_you > 0;
        let query = self.workspaces_filter.read(cx).value().to_string();

        let dragging_id = dragging_workspace_id(cx);
        let workbench_weak = cx.entity().downgrade();
        let drop_color = hsla(p.selection);
        let drop_accent = hsla(p.accent);
        let groups = self.workspace_groups();
        let last_group_idx = groups.len().saturating_sub(1);

        let mut cards: Vec<AnyElement> = Vec::new();
        for (group_idx, (_, group)) in groups.into_iter().enumerate() {
            let primary_idx = group[0];
            let child_tasks: Vec<(usize, usize)> =
                group.iter().copied().enumerate().skip(1).collect();

            let primary_ws = &self.workspaces[primary_idx];
            let primary_agents = self.drawer_agents_in(primary_idx, cx);

            // Filter by search query (workspace metadata, agents, and open tab titles).
            let primary_name = primary_ws.name();
            let mut group_fields: Vec<String> = vec![
                primary_name.clone(),
                primary_ws.branch.clone(),
                primary_ws.task.summary.clone().unwrap_or_default(),
            ];
            for agent in &primary_agents {
                group_fields.push(agent.agent_name.clone());
                group_fields.push(agent.summary.clone());
            }
            let primary_matches = {
                let refs: Vec<&str> = group_fields.iter().map(String::as_str).collect();
                matches_filter_query(&query, &refs)
            };
            let primary_tab_matches = !primary_matches
                && primary_ws.tabs.iter().any(|tab| {
                    let title =
                        crate::workbench_chrome::surface_tab_title(tab.focused_surface(), cx);
                    matches_filter_query(&query, &[&title])
                });

            let matching_children: Vec<(usize, usize)> = child_tasks
                .iter()
                .copied()
                .filter(|&(_, ci)| {
                    let cws = &self.workspaces[ci];
                    let c_agents = self.drawer_agents_in(ci, cx);
                    let mut c_fields = vec![
                        cws.name(),
                        cws.branch.clone(),
                        cws.task.summary.clone().unwrap_or_default(),
                    ];
                    for a in &c_agents {
                        c_fields.push(a.agent_name.clone());
                        c_fields.push(a.summary.clone());
                    }
                    let refs: Vec<&str> = c_fields.iter().map(String::as_str).collect();
                    let query_ok = primary_matches || matches_filter_query(&query, &refs);
                    let needs_ok = !needs_you_only
                        || c_agents.iter().any(|a| a.needs_you)
                        || self.workspace_counts(ci, cx).needs_you() > 0;
                    query_ok && needs_ok
                })
                .collect();

            let primary_has_needs_you = primary_agents.iter().any(|a| a.needs_you)
                || self.workspace_counts(primary_idx, cx).needs_you() > 0;
            let group_matches_query =
                primary_matches || primary_tab_matches || !matching_children.is_empty();
            let group_matches_needs =
                !needs_you_only || primary_has_needs_you || !matching_children.is_empty();
            if !group_matches_query || !group_matches_needs {
                continue;
            }

            let shown_primary_agents: Vec<&DrawerAgent> = primary_agents
                .iter()
                .filter(|a| {
                    let q_ok = primary_matches
                        || matches_filter_query(&query, &[&a.agent_name, &a.summary]);
                    let n_ok = !needs_you_only || a.needs_you;
                    q_ok && n_ok
                })
                .collect();

            let group_key = tasks::group_key(primary_ws);
            let group_active = group.contains(&self.active);
            let filter_active = !query.trim().is_empty() || needs_you_only;
            let force_expand = filter_active || (self.tabs_in_sidebar(cx) && group_active);
            let force_reason = if filter_active {
                "Expanded while filter is active"
            } else {
                "Expanded while showing active workspace tabs"
            };
            let collapsed = !force_expand && self.repository_collapsed(&group_key);
            let id = primary_ws.id;
            let dragging_self = dragging_id == Some(id);
            let tab_filter_query = if primary_matches { "" } else { query.as_str() };
            let repo = crate::repository_state::RepositoryStore::summary(&primary_ws.root, cx);

            // Scratch workspace card (preserves `follows tab`, collapse toggle, drag, menu, nested agents & open tabs).
            if primary_ws.kind == Kind::Scratch {
                let toggle_key = group_key.clone();
                let drag_wb = workbench_weak.clone();
                if collapsed {
                    let attention = self.attention_in(&group, None, cx);
                    let row = div()
                        .id(("ws-card", id))
                        .role(gpui_kit::Role::ListItem)
                        .aria_label(format!("{primary_name}, collapsed"))
                        .aria_expanded(false)
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(metrics::RADIUS))
                        .overflow_hidden()
                        .border_1()
                        .cursor_pointer()
                        .when(dragging_self, |d| d.opacity(0.35))
                        .when(group_active, |d| {
                            d.bg(hsla(p.accent.opacity(0.10)))
                                .border_color(hsla(p.accent.opacity(0.40)))
                        })
                        .when(!group_active, |d| {
                            d.bg(hsla(p.chrome.opacity(0.45)))
                                .border_color(hsla(p.hairline))
                                .hover(|s| s.bg(hsla(p.hover)))
                        })
                        .when(group_active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(2.))
                                    .bg(hsla(p.accent)),
                            )
                        })
                        .on_click(cx.listener(move |w, _, window, cx| {
                            w.activate_workspace(primary_idx, window, cx)
                        }))
                        .on_drag(
                            DraggedWorkspace {
                                id,
                                group_index: group_idx,
                                in_group_index: 0,
                            },
                            move |dragged, _, _, cx| {
                                spawn_workspace_drag_preview(
                                    &drag_wb,
                                    dragged.id,
                                    DragPreviewKind::WorkspaceCard { collapsed: true },
                                    cx,
                                )
                            },
                        )
                        .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                            if dragged.group_index == group_idx {
                                return style;
                            }
                            let style = style.bg(drop_color);
                            if dragged.group_index < group_idx {
                                style.border_b_2().border_color(drop_accent)
                            } else {
                                style.border_t_2().border_color(drop_accent)
                            }
                        })
                        .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                            cx.stop_propagation();
                            w.drop_workspace(dragged.id, id, cx);
                        }))
                        .tooltip(tooltip(self.workspace_help(primary_idx)))
                        .child(self.ws_toggle_button(id, true, false, toggle_key, force_reason, cx))
                        .child(icon(
                            "square-terminal",
                            13.,
                            if group_active {
                                p.accent
                            } else {
                                p.text_tertiary
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(if group_active {
                                    p.text
                                } else {
                                    p.text_secondary
                                }))
                                .child(primary_name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child("follows tab"),
                        )
                        .when(attention == 0, |d| {
                            d.children(self.workspace_agent_counts(primary_idx, cx))
                        })
                        .when(attention > 0, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .min_w(px(16.))
                                    .h(px(15.))
                                    .px(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(hsla(p.attention))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla(p.text_on_accent))
                                    .child(attention.to_string()),
                            )
                        })
                        .right_click_menu(self.workspace_menu(primary_idx, cx));
                    cards.push(row.into_any_element());
                    continue;
                }

                let mut nested = Vec::new();
                let mut shown_terminals = std::collections::HashSet::new();
                for agent in &shown_primary_agents {
                    shown_terminals.insert(agent.terminal.entity_id());
                    nested.push(self.drawer_agent_row(agent, Vec::new(), cx));
                }
                nested.extend(self.workspace_tab_rows(
                    primary_idx,
                    &shown_terminals,
                    tab_filter_query,
                    needs_you_only,
                    cx,
                ));
                let card = div()
                    .id(("ws-card", id))
                    .role(gpui_kit::Role::ListItem)
                    .aria_expanded(true)
                    .relative()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .rounded(px(metrics::RADIUS))
                    .overflow_hidden()
                    .border_1()
                    .when(dragging_self, |d| d.opacity(0.35))
                    .when(group_active, |d| {
                        d.bg(hsla(p.accent.opacity(0.10)))
                            .border_color(hsla(p.accent.opacity(0.40)))
                    })
                    .when(!group_active, |d| {
                        d.bg(hsla(p.chrome.opacity(0.60)))
                            .border_color(hsla(p.hairline))
                    })
                    .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                        if dragged.group_index == group_idx {
                            return style;
                        }
                        let style = style.bg(drop_color);
                        if dragged.group_index < group_idx {
                            style.border_b_2().border_color(drop_accent)
                        } else {
                            style.border_t_2().border_color(drop_accent)
                        }
                    })
                    .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                        cx.stop_propagation();
                        w.drop_workspace(dragged.id, id, cx);
                    }))
                    .when(group_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(hsla(p.accent)),
                        )
                    })
                    .child(
                        div()
                            .id(("ws-header", id))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(8.))
                            .py(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(p.hover)))
                            .on_click(cx.listener(move |w, _, window, cx| {
                                w.activate_workspace(primary_idx, window, cx)
                            }))
                            .on_drag(
                                DraggedWorkspace {
                                    id,
                                    group_index: group_idx,
                                    in_group_index: 0,
                                },
                                move |dragged, _, _, cx| {
                                    spawn_workspace_drag_preview(
                                        &drag_wb,
                                        dragged.id,
                                        DragPreviewKind::WorkspaceCard { collapsed: false },
                                        cx,
                                    )
                                },
                            )
                            .tooltip(tooltip(self.workspace_help(primary_idx)))
                            .child(self.ws_toggle_button(
                                id,
                                false,
                                force_expand,
                                toggle_key,
                                force_reason,
                                cx,
                            ))
                            .child(icon(
                                "square-terminal",
                                13.,
                                if group_active {
                                    p.accent
                                } else {
                                    p.text_tertiary
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(if group_active {
                                        p.text
                                    } else {
                                        p.text_secondary
                                    }))
                                    .child(primary_name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child("follows tab"),
                            )
                            .children(self.workspace_port_badge(("ws-port", id), primary_ws))
                            .right_click_menu(self.workspace_menu(primary_idx, cx)),
                    )
                    .when(!nested.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .p(px(6.))
                                .border_t_1()
                                .border_color(hsla(p.hairline))
                                .bg(hsla(p.chrome.opacity(0.60)))
                                .children(nested),
                        )
                    });
                cards.push(card.into_any_element());
                continue;
            }

            // Collapsed folder workspace card: compact 1-line row
            if collapsed {
                // Derive the main checkout root from cached `task.common_dir`
                // instead of opening libgit2 on every render.
                let main = primary_ws
                    .task
                    .common_dir
                    .as_deref()
                    .and_then(|d| std::path::Path::new(d).parent())
                    .map(|p| p.to_string_lossy().into_owned())
                    .or_else(|| Some(primary_ws.root.to_string_lossy().into_owned()));
                let attention = self.attention_in(&group, main.as_deref(), cx);
                let toggle_key = group_key.clone();
                let drag_wb = workbench_weak.clone();
                let row = div()
                    .id(("ws-card", id))
                    .role(gpui_kit::Role::ListItem)
                    .aria_label(format!("{primary_name}, collapsed"))
                    .aria_expanded(false)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(8.))
                    .rounded(px(metrics::RADIUS))
                    .overflow_hidden()
                    .border_1()
                    .cursor_pointer()
                    .when(dragging_self, |d| d.opacity(0.35))
                    .when(group_active, |d| {
                        d.bg(hsla(p.accent.opacity(0.10)))
                            .border_color(hsla(p.accent.opacity(0.40)))
                    })
                    .when(!group_active, |d| {
                        d.bg(hsla(p.chrome.opacity(0.45)))
                            .border_color(hsla(p.hairline))
                            .hover(|s| s.bg(hsla(p.hover)))
                    })
                    .when(group_active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(hsla(p.accent)),
                        )
                    })
                    .on_click(cx.listener(move |w, _, window, cx| {
                        w.activate_workspace(primary_idx, window, cx)
                    }))
                    .on_drag(
                        DraggedWorkspace {
                            id,
                            group_index: group_idx,
                            in_group_index: 0,
                        },
                        move |dragged, _, _, cx| {
                            spawn_workspace_drag_preview(
                                &drag_wb,
                                dragged.id,
                                DragPreviewKind::WorkspaceCard { collapsed: true },
                                cx,
                            )
                        },
                    )
                    .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                        if dragged.group_index == group_idx {
                            return style;
                        }
                        let style = style.bg(drop_color);
                        if dragged.group_index < group_idx {
                            style.border_b_2().border_color(drop_accent)
                        } else {
                            style.border_t_2().border_color(drop_accent)
                        }
                    })
                    .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                        cx.stop_propagation();
                        w.drop_workspace(dragged.id, id, cx);
                    }))
                    .tooltip(tooltip(self.workspace_help(primary_idx)))
                    .child(self.ws_toggle_button(id, true, false, toggle_key, force_reason, cx))
                    .child(icon(
                        if repo.is_some() {
                            "folder-git-2"
                        } else {
                            "folder"
                        },
                        13.,
                        if group_active {
                            p.accent
                        } else {
                            p.text_tertiary
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(if group_active {
                                p.text
                            } else {
                                p.text_secondary
                            }))
                            .child(primary_name),
                    )
                    .when(!primary_ws.branch.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink(1.)
                                .max_w(px(96.))
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(hsla(p.text_tertiary))
                                .child(primary_ws.branch.clone()),
                        )
                    })
                    .when(attention == 0, |d| {
                        d.children(self.workspace_agent_counts(primary_idx, cx))
                    })
                    .when(attention > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .min_w(px(16.))
                                .h(px(15.))
                                .px(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(hsla(p.attention))
                                .text_size(px(10.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(hsla(p.text_on_accent))
                                .child(attention.to_string()),
                        )
                    })
                    .right_click_menu(self.workspace_menu(primary_idx, cx));
                cards.push(row.into_any_element());
                continue;
            }

            // Expanded Workspace Accordion Card
            let toggle_key = group_key.clone();
            let primary_chips = self.task_chips(primary_idx, cx);
            let has_agent_port = primary_ws.has_agent_port();
            let port_badge = self.workspace_port_badge(("ws-port", id), primary_ws);
            let show_line_2 =
                !primary_ws.branch.is_empty() || has_agent_port || !primary_chips.is_empty();

            let mut nested_rows: Vec<AnyElement> = Vec::new();
            let mut shown_terminals = std::collections::HashSet::new();
            for agent in &shown_primary_agents {
                shown_terminals.insert(agent.terminal.entity_id());
                nested_rows.push(self.drawer_agent_row(agent, Vec::new(), cx));
            }
            for &(in_group_idx, ci) in &matching_children {
                nested_rows.push(self.drawer_child_task_row(ci, group_idx, in_group_idx, cx));
            }
            nested_rows.extend(self.workspace_tab_rows(
                primary_idx,
                &shown_terminals,
                tab_filter_query,
                needs_you_only,
                cx,
            ));

            let drag_wb = workbench_weak.clone();
            let header = div()
                .id(("ws-header", id))
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(8.))
                .py(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(p.hover)))
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.activate_workspace(primary_idx, window, cx)
                }))
                .on_drag(
                    DraggedWorkspace {
                        id,
                        group_index: group_idx,
                        in_group_index: 0,
                    },
                    move |dragged, _, _, cx| {
                        spawn_workspace_drag_preview(
                            &drag_wb,
                            dragged.id,
                            DragPreviewKind::WorkspaceCard { collapsed: false },
                            cx,
                        )
                    },
                )
                .tooltip(tooltip(self.workspace_help(primary_idx)))
                // Line 1: chevron-down, folder-git-2, workspace name, live port badge, git diff
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .min_w_0()
                        .child(self.ws_toggle_button(
                            id,
                            false,
                            force_expand,
                            toggle_key,
                            force_reason,
                            cx,
                        ))
                        .child(icon(
                            if repo.is_some() {
                                "folder-git-2"
                            } else {
                                "folder"
                            },
                            13.,
                            if group_active {
                                p.accent
                            } else {
                                p.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(primary_name),
                        )
                        .children(port_badge)
                        .children(repo.as_ref().filter(|r| r.behind > 0).map(|r| {
                            let behind = r.behind;
                            let upstream = r.upstream.clone().unwrap_or_default();
                            let root = r.root.clone();
                            div()
                                .id(("ws-behind", id))
                                .flex_none()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.))
                                .text_color(hsla(p.text_tertiary))
                                .hover(|s| s.text_color(hsla(p.text)))
                                .cursor_pointer()
                                .tooltip(tooltip(format!(
                                    "{behind} commit{} behind {upstream}: click to pull",
                                    if behind == 1 { "" } else { "s" }
                                )))
                                .on_click(cx.listener(move |w, _, window, cx| {
                                    cx.stop_propagation();
                                    let repo =
                                        crate::repository_state::RepositoryStore::state(&root, cx);
                                    w.git_pull(&repo, None, window, cx);
                                }))
                                .child(format!("\u{2193}{behind}"))
                        }))
                        .children(
                            repo.as_ref()
                                .filter(|r| r.changed > 0)
                                .map(|r| diff_stat(r.added, r.removed, p)),
                        ),
                )
                // Line 2: indented monospace branch name + task chips on left; `app by agent` on right
                .when(show_line_2, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .pl(px(21.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .flex_1()
                                    .when(!primary_ws.branch.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis_middle()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.))
                                                .text_color(hsla(p.text_tertiary))
                                                .child(primary_ws.branch.clone()),
                                        )
                                    })
                                    .children(primary_chips),
                            )
                            .when(has_agent_port, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(hsla(p.text_tertiary))
                                        .child("app by agent"),
                                )
                            }),
                    )
                })
                .right_click_menu(self.workspace_menu(primary_idx, cx));

            let card = div()
                .id(("ws-card", id))
                .role(gpui_kit::Role::ListItem)
                .aria_expanded(true)
                .relative()
                .flex()
                .flex_none()
                .flex_col()
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .border_1()
                .when(dragging_self, |d| d.opacity(0.35))
                .when(group_active, |d| {
                    d.bg(hsla(p.accent.opacity(0.10)))
                        .border_color(hsla(p.accent.opacity(0.40)))
                })
                .when(!group_active, |d| {
                    d.bg(hsla(p.chrome.opacity(0.60)))
                        .border_color(hsla(p.hairline))
                })
                .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                    if dragged.group_index == group_idx {
                        if dragged.in_group_index > 1 {
                            return style.bg(drop_color);
                        }
                        return style;
                    }
                    let style = style.bg(drop_color);
                    if dragged.group_index < group_idx {
                        style.border_b_2().border_color(drop_accent)
                    } else {
                        style.border_t_2().border_color(drop_accent)
                    }
                })
                .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                    cx.stop_propagation();
                    w.drop_workspace(dragged.id, id, cx);
                }))
                .when(group_active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(hsla(p.accent)),
                    )
                })
                .child(header)
                .when(!nested_rows.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .p(px(6.))
                            .border_t_1()
                            .border_color(hsla(p.hairline))
                            .bg(hsla(p.chrome.opacity(0.60)))
                            .children(nested_rows),
                    )
                });
            cards.push(card.into_any_element());
        }

        let summary_text = {
            let mut parts: Vec<String> = Vec::new();
            if total_apps > 0 {
                parts.push(apps_running_label(total_apps));
            }
            if total_working > 0 {
                parts.push(format!("{total_working} working"));
            }
            if counts.finished > 0 {
                parts.push(format!("{} finished", counts.finished));
            }
            if parts.is_empty() {
                "All idle".to_string()
            } else {
                parts.join(" · ")
            }
        };
        let empty = cards.is_empty();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.panel))
            .child(self.workspaces_drawer_header(
                "WORKSPACES",
                Some(self.workspaces.len()),
                "workspaces-new-task",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(6.))
                    .border_b_1()
                    .border_color(hsla(p.hairline))
                    .child(
                        div()
                            .capture_key_down(cx.listener(
                                |w, event: &gpui_kit::KeyDownEvent, window, cx| {
                                    if !event.keystroke.modifiers.modified()
                                        && event.keystroke.key == "escape"
                                    {
                                        let has_text =
                                            !w.workspaces_filter.read(cx).value().is_empty();
                                        if has_text {
                                            w.workspaces_filter
                                                .update(cx, |state, cx| state.clean(window, cx));
                                        } else {
                                            w.focus_active(window, cx);
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(drawer_filter_input(
                                "workspaces-filter-clear",
                                &self.workspaces_filter,
                                p,
                                window,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .px(px(2.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(summary_text),
                            )
                            .when(total_needs_you > 0, |d| {
                                d.child(
                                    div()
                                        .id("workspaces-needs-you-toggle")
                                        .role(gpui_kit::Role::Button)
                                        .aria_label(format!(
                                            "{total_needs_you} needs you, click to filter"
                                        ))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .h(px(18.))
                                        .px(px(7.))
                                        .rounded_full()
                                        .bg(hsla(p.attention))
                                        .hover(|s| s.bg(hsla(p.attention.opacity(0.88))))
                                        .when(needs_you_only, |d| {
                                            d.border_1().border_color(hsla(p.text))
                                        })
                                        .cursor_pointer()
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hsla(p.text_on_accent))
                                        .tooltip(tooltip(if needs_you_only {
                                            "Showing items needing you (click to show all)"
                                        } else {
                                            "Filter to workspaces & tasks needing you"
                                        }))
                                        .on_click(cx.listener(|w, _, _, cx| {
                                            w.workspaces_needs_you_only =
                                                !w.workspaces_needs_you_only;
                                            cx.notify();
                                        }))
                                        .child(format!("{total_needs_you} needs you")),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("workspaces")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.workspaces_scroll)
                            .px(px(8.))
                            .py(px(8.))
                            .gap(px(6.))
                            .on_drop(cx.listener(|w, dragged: &DraggedWorkspace, _, cx| {
                                w.drop_workspace_at_end(dragged.id, cx);
                            }))
                            .children(cards)
                            .when(!empty, |d| {
                                d.child(
                                    div()
                                        .id("workspaces-drop-tail")
                                        .flex_1()
                                        .min_h(px(24.))
                                        .w_full()
                                        .rounded(px(metrics::RADIUS_SMALL))
                                        .drag_over::<DraggedWorkspace>(
                                            move |style, dragged, _, _| {
                                                if dragged.group_index == last_group_idx {
                                                    return style;
                                                }
                                                style
                                                    .border_t_2()
                                                    .border_color(drop_accent)
                                                    .bg(drop_color)
                                            },
                                        )
                                        .on_drop(cx.listener(
                                            |w, dragged: &DraggedWorkspace, _, cx| {
                                                cx.stop_propagation();
                                                w.drop_workspace_at_end(dragged.id, cx);
                                            },
                                        )),
                                )
                            })
                            .when(empty, |d| {
                                let has_filter =
                                    !query.trim().is_empty() || self.workspaces_needs_you_only;
                                d.child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(8.))
                                        .px(px(16.))
                                        .py(px(16.))
                                        .child(icon("search", 20., p.text_tertiary))
                                        .child(
                                            div()
                                                .text_center()
                                                .text_size(px(12.))
                                                .text_color(hsla(p.text_secondary))
                                                .child("No matching workspaces or tasks"),
                                        )
                                        .when(has_filter, |d| {
                                            d.child(
                                                div()
                                                    .id("workspaces-clear-filter")
                                                    .role(gpui_kit::Role::Button)
                                                    .aria_label("Clear Filter")
                                                    .px(px(8.))
                                                    .py(px(3.))
                                                    .rounded(px(metrics::RADIUS_SMALL))
                                                    .bg(hsla(p.raised))
                                                    .border_1()
                                                    .border_color(hsla(p.hairline))
                                                    .text_size(px(11.))
                                                    .text_color(hsla(p.text))
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(hsla(p.hover)))
                                                    .on_click(cx.listener(|w, _, window, cx| {
                                                        w.workspaces_filter
                                                            .update(cx, |state, cx| {
                                                                state.clean(window, cx)
                                                            });
                                                        w.workspaces_needs_you_only = false;
                                                        cx.notify();
                                                    }))
                                                    .child("Clear Filter"),
                                            )
                                        }),
                                )
                            }),
                    )
                    .vertical_scrollbar(&self.workspaces_scroll),
            )
            .child(self.new_workspace_footer("workspaces-new-workspace", cx))
            .into_any_element()
    }

    /// Workspaces Scope Drawer shown beside Agent Activity (`SidebarPanel::Activity`).
    pub(crate) fn activity_scope_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let counts = self.agent_counts(cx);
        let total_waiting = counts.needs_you();
        let total_working = counts.working;
        let total_apps = self.total_running_ports();
        let activity_open = self.activity_shown().1;
        let active_filter = self
            .activity_views()
            .first()
            .and_then(|v| v.read(cx).workspace_filter());

        let mut ws_cards: Vec<AnyElement> = Vec::new();
        let drop_color = hsla(p.selection);
        let drop_accent = hsla(p.accent);
        let dragging_id = dragging_workspace_id(cx);
        let workbench_weak = cx.entity().downgrade();
        let groups = self.workspace_groups();
        let last_group_idx = groups.len().saturating_sub(1);
        for (group_idx, (_, group)) in groups.into_iter().enumerate() {
            for (in_group_idx, idx) in group.into_iter().enumerate() {
                let ws = &self.workspaces[idx];
                let id = ws.id;
                let is_child_task = in_group_idx > 0;
                let dragging_self = dragging_id == Some(id);
                let drag_wb = workbench_weak.clone();
                let ws_name = ws.name();
                let is_active = idx == self.active;
                let is_filtered = activity_open && active_filter == Some(id);
                let card_selected = is_filtered || (!activity_open && is_active);
                let repo = crate::repository_state::RepositoryStore::summary(&ws.root, cx);
                let ws_counts = self.workspace_counts(idx, cx);
                let waiting = ws_counts.needs_you();
                let working = ws_counts.working;
                let finished = ws_counts.finished;
                let port_badge = self.workspace_port_badge(("activity-ws-port", id), ws);
                let ws_icon = if is_child_task {
                    "git-branch"
                } else {
                    match (ws.kind, repo.is_some()) {
                        (Kind::Scratch, _) => "square-terminal",
                        (Kind::Folder, true) => "folder-git-2",
                        (Kind::Folder, false) => "folder",
                    }
                };

                let status_row = if waiting > 0 || working > 0 || finished > 0 {
                    let mut parts = div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .min_w_0()
                        .text_size(px(11.));
                    let mut added_part = false;
                    if waiting > 0 {
                        parts = parts.child(
                            div()
                                .text_color(hsla(p.attention))
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!("{waiting} waiting")),
                        );
                        added_part = true;
                    }
                    if working > 0 {
                        if added_part {
                            parts = parts.child(div().text_color(hsla(p.text_tertiary)).child("·"));
                        }
                        parts = parts.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .text_color(hsla(p.working))
                                .child(working_ring(9., 1.4, p))
                                .child(format!("{working} working")),
                        );
                        added_part = true;
                    }
                    if finished > 0 {
                        if added_part {
                            parts = parts.child(div().text_color(hsla(p.text_tertiary)).child("·"));
                        }
                        parts = parts.child(
                            div()
                                .text_color(hsla(p.success))
                                .child(format!("{finished} finished")),
                        );
                    }
                    parts.into_any_element()
                } else {
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child("Idle")
                        .into_any_element()
                };

                ws_cards.push(
                    div()
                        .id(("activity-ws", id))
                        .role(gpui_kit::Role::ListItem)
                        .aria_label(ws_name.clone())
                        .relative()
                        .overflow_hidden()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .gap(px(4.))
                        .when(is_child_task, |d| d.ml(px(12.)))
                        .px(px(9.))
                        .py(px(7.))
                        .rounded(px(metrics::RADIUS))
                        .border_1()
                        .when(dragging_self, |d| d.opacity(0.35))
                        .when(card_selected, |d| {
                            d.bg(hsla(p.accent.opacity(0.10)))
                                .border_color(hsla(p.accent.opacity(0.40)))
                        })
                        .when(!card_selected, |d| {
                            d.bg(hsla(p.chrome.opacity(0.60)))
                                .border_color(hsla(p.hairline))
                                .hover(|s| s.bg(hsla(p.hover)))
                        })
                        .when(card_selected, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(2.))
                                    .bg(hsla(p.accent)),
                            )
                        })
                        .cursor_pointer()
                        .tooltip(tooltip(self.workspace_help(idx)))
                        .on_click(cx.listener(move |w, _, window, cx| {
                            if w.activity_shown().1 {
                                for view in w.activity_views() {
                                    view.update(cx, |v, cx| v.set_workspace_filter(Some(id), cx));
                                }
                                cx.notify();
                            } else {
                                w.activate_workspace(idx, window, cx);
                            }
                        }))
                        .on_drag(
                            DraggedWorkspace {
                                id,
                                group_index: group_idx,
                                in_group_index: in_group_idx,
                            },
                            move |dragged, _, _, cx| {
                                spawn_workspace_drag_preview(
                                    &drag_wb,
                                    dragged.id,
                                    DragPreviewKind::ActivityCard,
                                    cx,
                                )
                            },
                        )
                        .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                            if dragged.id == id {
                                return style;
                            }
                            if dragged.group_index == group_idx {
                                if dragged.in_group_index == 0 {
                                    return style;
                                }
                                let target_pos = in_group_idx.max(1);
                                if dragged.in_group_index == target_pos {
                                    return style;
                                }
                                let style = style.bg(drop_color);
                                return if dragged.in_group_index < target_pos {
                                    style.border_b_2().border_color(drop_accent)
                                } else {
                                    style.border_t_2().border_color(drop_accent)
                                };
                            }
                            let style = style.bg(drop_color);
                            if dragged.group_index < group_idx {
                                style.border_b_2().border_color(drop_accent)
                            } else {
                                style.border_t_2().border_color(drop_accent)
                            }
                        })
                        .on_drop(cx.listener(move |w, dragged: &DraggedWorkspace, _, cx| {
                            cx.stop_propagation();
                            w.drop_workspace(dragged.id, id, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(icon(
                                    ws_icon,
                                    13.,
                                    if card_selected {
                                        p.accent
                                    } else {
                                        p.text_tertiary
                                    },
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(p.text))
                                        .child(ws_name),
                                )
                                .children(port_badge),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .pl(px(19.))
                                .min_w_0()
                                .child(status_row)
                                .children(
                                    repo.as_ref()
                                        .filter(|r| r.changed > 0)
                                        .map(|r| diff_stat(r.added, r.removed, p)),
                                ),
                        )
                        .right_click_menu(self.workspace_menu(idx, cx))
                        .into_any_element(),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.panel))
            .child(self.workspaces_drawer_header("ACTIVITY SCOPE", None, "activity-new-task", cx))
            .child(
                div()
                    .id("activity-all-workspaces")
                    .role(gpui_kit::Role::Button)
                    .aria_label("All Workspaces")
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .mx(px(8.))
                    .mt(px(8.))
                    .mb(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(metrics::RADIUS))
                    .overflow_hidden()
                    .border_1()
                    .when(activity_open && active_filter.is_none(), |d| {
                        d.bg(hsla(p.accent.opacity(0.10)))
                            .border_color(hsla(p.accent.opacity(0.40)))
                    })
                    .when(!(activity_open && active_filter.is_none()), |d| {
                        d.bg(hsla(p.chrome.opacity(0.60)))
                            .border_color(hsla(p.hairline))
                            .hover(|s| s.bg(hsla(p.hover)))
                    })
                    .cursor_pointer()
                    .when(activity_open && active_filter.is_none(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(hsla(p.accent)),
                        )
                    })
                    .on_click(cx.listener(|w, _, window, cx| {
                        w.open_agent_activity(window, cx);
                        for view in w.activity_views() {
                            view.update(cx, |v, cx| v.set_workspace_filter(None, cx));
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(icon("layers", 13., p.accent))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(p.text))
                                            .child("All Workspaces"),
                                    ),
                            )
                            .child(
                                div()
                                    .pl(px(19.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child({
                                        let mut parts: Vec<String> = Vec::new();
                                        if counts.finished > 0 {
                                            parts.push(format!("{} finished", counts.finished));
                                        }
                                        if total_working > 0 {
                                            parts.push(format!("{total_working} working"));
                                        }
                                        if total_apps > 0 {
                                            parts.push(apps_running_label(total_apps));
                                        }
                                        if parts.is_empty() {
                                            if total_waiting > 0 {
                                                format!("{total_waiting} waiting")
                                            } else {
                                                "All idle".to_string()
                                            }
                                        } else {
                                            parts.join(" · ")
                                        }
                                    }),
                            ),
                    )
                    .when(total_waiting > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(18.))
                                .px(px(7.))
                                .rounded_full()
                                .bg(hsla(p.attention))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(p.text_on_accent))
                                .child(format!("{total_waiting} waiting")),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("activity-workspaces")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.workspaces_scroll)
                            .px(px(8.))
                            .pb(px(8.))
                            .gap(px(5.))
                            .on_drop(cx.listener(|w, dragged: &DraggedWorkspace, _, cx| {
                                w.drop_workspace_at_end(dragged.id, cx);
                            }))
                            .children(ws_cards)
                            .child(
                                div()
                                    .id("activity-workspaces-drop-tail")
                                    .flex_1()
                                    .min_h(px(24.))
                                    .w_full()
                                    .rounded(px(metrics::RADIUS_SMALL))
                                    .drag_over::<DraggedWorkspace>(move |style, dragged, _, _| {
                                        if dragged.group_index == last_group_idx {
                                            return style;
                                        }
                                        style.border_t_2().border_color(drop_accent).bg(drop_color)
                                    })
                                    .on_drop(cx.listener(
                                        |w, dragged: &DraggedWorkspace, _, cx| {
                                            cx.stop_propagation();
                                            w.drop_workspace_at_end(dragged.id, cx);
                                        },
                                    )),
                            ),
                    )
                    .vertical_scrollbar(&self.workspaces_scroll),
            )
            .child(self.new_workspace_footer("activity-new-workspace", cx))
            .into_any_element()
    }
}

impl Workbench {
    /// The task commands from the palette, menus and keys.
    pub(crate) fn run_task_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            "new_task" => self.present_new_task(None, false, window, cx),
            "finish_task" => self.open_finish_task(None, window, cx),
            "archive_task" => {
                let index = self.active;
                self.archive_task(index, window, cx)
            }
            "new_task_from_branch" => self.show_palette("task:", window, cx),
            _ => {}
        }
    }

    fn workspace_group_items(&self) -> Vec<(String, bool)> {
        self.workspaces
            .iter()
            .map(|w| (tasks::group_key(w), w.task.is_task))
            .collect()
    }

    /// The sidebar's groups: workspaces in their order, those of one
    /// repository gathered at the first one's place with any non-task primary
    /// workspace first. Each group: its header's name (a repository with two
    /// or more workspaces), its rows.
    pub(crate) fn workspace_groups(&self) -> Vec<(Option<String>, Vec<usize>)> {
        let items = self.workspace_group_items();
        normalized_groups(&items)
            .into_iter()
            .map(|group| {
                let name = (group.len() > 1)
                    .then(|| self.workspaces[group[0]].task.repository_name())
                    .flatten();
                (name, group)
            })
            .collect()
    }

    /// Put the workspaces in the order of `order` (indexes into them),
    /// keeping the same one shown. The order is saved with the session.
    fn reorder_workspaces(&mut self, order: Vec<usize>, cx: &mut Context<Self>) {
        if order.len() != self.workspaces.len() {
            return;
        }
        let active = self.workspaces[self.active].id;
        let mut old: Vec<Option<Workspace>> = std::mem::take(&mut self.workspaces)
            .into_iter()
            .map(Some)
            .collect();
        self.workspaces = order.into_iter().filter_map(|i| old[i].take()).collect();
        self.active = self
            .workspaces
            .iter()
            .position(|w| w.id == active)
            .unwrap_or(0);
        cx.notify();
    }

    /// Where workspace `index` lands one row up (-1) or down (+1) as the
    /// sidebar shows them (a repository's workspaces together).
    fn moved_order(&self, index: usize, step: isize) -> Option<Vec<usize>> {
        let items = self.workspace_group_items();
        move_workspace_order(&items, index, step)
    }

    pub(crate) fn move_workspace(&mut self, index: usize, step: isize, cx: &mut Context<Self>) {
        if let Some(order) = self.moved_order(index, step) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// A workspace row dropped on another: among its repository's rows when
    /// they share one, else its whole group to the target's group.
    pub(crate) fn drop_workspace(&mut self, dragged: u64, target: u64, cx: &mut Context<Self>) {
        let find = |id: u64| self.workspaces.iter().position(|w| w.id == id);
        let (Some(from), Some(to)) = (find(dragged), find(target)) else {
            return;
        };
        let items = self.workspace_group_items();
        if let Some(order) = drop_workspace_order(&items, from, to) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// A workspace row dropped into empty space at the bottom of the list:
    /// move its whole group to the end.
    pub(crate) fn drop_workspace_at_end(&mut self, dragged: u64, cx: &mut Context<Self>) {
        let Some(from) = self.workspaces.iter().position(|w| w.id == dragged) else {
            return;
        };
        let items = self.workspace_group_items();
        if let Some(order) = drop_workspace_at_end_order(&items, from) {
            self.reorder_workspaces(order, cx);
        }
    }

    /// Whether the sidebar shows the rows of the repository group whose
    /// key (`tasks::group_key`) is `key`.
    pub(crate) fn repository_collapsed(&self, key: &str) -> bool {
        self.collapsed_repositories.contains(key)
    }

    /// The sidebar shows the workspace you switched to, however you did (a
    /// click, the palette, a notification, `impulse open`): its
    /// repository's rows come out from under a collapsed header. Only when
    /// the active workspace changes, so collapsing the one you're in sticks.
    pub(crate) fn follow_active_repository(&mut self) {
        let Some(workspace) = self.workspaces.get(self.active) else {
            return;
        };
        if self.collapse_follows == Some(workspace.id) {
            return;
        }
        self.collapse_follows = Some(workspace.id);
        self.collapsed_repositories
            .remove(&tasks::group_key(workspace));
    }

    /// Collapse or expand a repository's group in the sidebar
    /// (`follow_active_repository` expands the one you switch into).
    pub(crate) fn toggle_repository(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed_repositories.remove(key) {
            self.collapsed_repositories.insert(key.to_string());
        }
        cx.notify();
    }

    /// The row's task chips: "Ready to finish", "merged", and the overlap count.
    pub(crate) fn task_chips(&self, index: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = &self.palette;
        let workspace = &self.workspaces[index];
        let task = &workspace.task;
        let mut chips = Vec::new();
        if let Some((view, info)) = workspace.all_surfaces().find_map(|s| match s {
            crate::workspace::Surface::TaskFinish(view) => view
                .read(cx)
                .pending_info()
                .map(|info| (view.clone(), info)),
            _ => None,
        }) {
            let label = if info.failed {
                "Finish paused"
            } else {
                "Ready to finish"
            };
            let color = if info.failed { p.warning } else { p.attention };
            let help = info.detail;
            chips.push(
                div()
                    .id(("finish-ready", workspace.id))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(color.opacity(0.14)))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hsla(color.opacity(0.24))))
                    .font_family(crate::workbench::UI_FONT)
                    .text_size(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(color))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |workbench, _, window, cx| {
                        cx.stop_propagation();
                        workbench.reveal_finish_tab(&view, window, cx);
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        if task.merged {
            chips.push(
                div()
                    .id(("merged", workspace.id))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .text_color(hsla(p.success))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Its branch is merged into its base: archive it when you're done",
                        )
                        .build(window, cx)
                    })
                    .child("merged")
                    .into_any_element(),
            );
        }
        if !task.overlaps.is_empty() {
            let path = task_registry::canonical(&workspace.root.to_string_lossy());
            let mut shared: Vec<&String> = task.overlaps.iter().flat_map(|p| &p.files).collect();
            shared.sort();
            shared.dedup();
            let help = task
                .overlaps
                .iter()
                .map(|pair| {
                    let count = pair.files.len();
                    format!(
                        "Shares {count} file{} with {}",
                        if count == 1 { "" } else { "s" },
                        pair.other(&path).name
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let id = workspace.id;
            chips.push(
                div()
                    .id(("overlaps", id))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |workbench, _, window, cx| {
                        cx.stop_propagation();
                        workbench.present_overlaps(id, window, cx)
                    }))
                    .child(icon("triangle-alert", 10., p.warning))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .text_color(hsla(p.warning))
                            .child(shared.len().to_string()),
                    )
                    .into_any_element(),
            );
        }
        chips
    }

    /// The row's tooltip: its folder, branch, task summary and state.
    pub(crate) fn workspace_help(&self, index: usize) -> String {
        let workspace = &self.workspaces[index];
        let mut lines = vec![match workspace.kind {
            Kind::Scratch => "Scratch: the file tree follows the active tab".to_string(),
            Kind::Folder => workspace.root.display().to_string(),
        }];
        if !workspace.branch.is_empty() {
            lines.push(format!("Branch: {}", workspace.branch));
        }
        if let Some(summary) = &workspace.task.summary {
            lines.push(summary.clone());
        }
        if workspace.subagent.is_some() {
            lines.push("A Claude Code subagent's worktree".into());
        }
        if workspace.task.merged {
            lines.push("Merged into its base".into());
        } else if workspace.task.upstream_gone {
            lines
                .push("Its branch was deleted on the remote; it may have been merged there".into());
        }
        let tabs = workspace.tabs.len();
        lines.push(format!("{tabs} tab{}", if tabs == 1 { "" } else { "s" }));
        lines.join("\n")
    }

    /// The row's context menu, built lazily when right-clicked (avoiding
    /// O(W^2) `moved_order` checks and menu allocations on every render).
    pub(crate) fn workspace_menu(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui_kit::App) -> MenuSpec + 'static {
        let id = self.workspaces[index].id;
        let workbench = cx.entity().downgrade();
        move |_, cx| {
            let Some(entity) = workbench.upgrade() else {
                return MenuSpec::new();
            };
            let root_for_summary = {
                let w = entity.read(cx);
                let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) else {
                    return MenuSpec::new();
                };
                w.workspaces[index].root.clone()
            };
            let changed = crate::repository_state::RepositoryStore::summary(&root_for_summary, cx)
                .is_some_and(|r| r.changed > 0);
            let items: Vec<(String, bool, Option<MenuAction>)> = {
                let w = entity.read(cx);
                let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) else {
                    return MenuSpec::new();
                };
                let workspace = &w.workspaces[index];
                let task = &workspace.task;
                let in_repository = task.common_dir.is_some();
                let mut items: Vec<(String, bool, Option<MenuAction>)> = Vec::new();
                let mut push = |title: &str, enabled: bool, run: Option<MenuAction>| {
                    items.push((title.to_string(), enabled, run));
                };
                if task.merged {
                    push(
                        "Archive Task…",
                        true,
                        action(|w, i, window, cx| w.archive_task(i, window, cx)),
                    );
                    push("", false, None);
                } else if task.is_task {
                    push(
                        "Finish Task…",
                        true,
                        action(|w, i, window, cx| w.open_finish_task(Some(i), window, cx)),
                    );
                    push("", false, None);
                }
                if in_repository {
                    push(
                        "New Task…",
                        true,
                        action(|w, i, window, cx| w.present_new_task(Some(i), false, window, cx)),
                    );
                    if !task.is_task && changed {
                        push(
                            "Move Changes to New Task…",
                            true,
                            action(|w, i, window, cx| {
                                w.present_new_task(Some(i), true, window, cx)
                            }),
                        );
                    }
                    push(
                        "Project Setup…",
                        true,
                        action(|w, i, window, cx| w.open_project_setup(Some(i), None, window, cx)),
                    );
                }
                push(
                    "Open Folder as Workspace…",
                    true,
                    action(|w, _, window, cx| w.run_command("open_workspace", window, cx)),
                );
                push("", false, None);
                push(
                    "Rename…",
                    true,
                    action(|w, i, window, cx| w.rename_workspace(i, window, cx)),
                );
                if workspace.kind == Kind::Folder {
                    push(
                        crate::file_tree_actions::REVEAL,
                        true,
                        action(|w, i, _, cx| {
                            crate::file_tree_actions::reveal(&w.workspaces[i].root.clone(), cx)
                        }),
                    );
                    push(
                        "Copy Path",
                        true,
                        action(|w, i, _, cx| {
                            let path = w.workspaces[i].root.to_string_lossy().into_owned();
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path));
                        }),
                    );
                }
                push("", false, None);
                if !(w.tabs_in_sidebar(cx) && index == w.active) {
                    let group_key = tasks::group_key(workspace);
                    let collapsed = w.repository_collapsed(&group_key);
                    push(
                        if collapsed { "Expand" } else { "Collapse" },
                        true,
                        action(move |w, _, _, cx| {
                            w.toggle_repository(&group_key, cx);
                        }),
                    );
                }
                push(
                    "Move Up",
                    w.moved_order(index, -1).is_some(),
                    action(|w, i, _, cx| w.move_workspace(i, -1, cx)),
                );
                push(
                    "Move Down",
                    w.moved_order(index, 1).is_some(),
                    action(|w, i, _, cx| w.move_workspace(i, 1, cx)),
                );
                push("", false, None);
                if task.is_task && !task.merged {
                    push(
                        "Archive Task…",
                        true,
                        action(|w, i, window, cx| w.archive_task(i, window, cx)),
                    );
                }
                if task.repository_has_merged_tasks {
                    push(
                        "Archive Merged Tasks…",
                        true,
                        action(|w, i, window, cx| w.present_archive_merged_tasks(i, window, cx)),
                    );
                }
                if w.can_close_workspace(index) {
                    push(
                        "Close Workspace",
                        true,
                        action(|w, i, window, cx| w.close_workspace(i, window, cx)),
                    );
                }
                items
            };
            let mut menu = MenuSpec::new();
            for (title, enabled, run) in items {
                let Some(run) = run else {
                    menu = menu.separator();
                    continue;
                };
                let workbench = workbench.clone();
                menu = menu.item_enabled(title, enabled, move |window, cx| {
                    let _ = workbench.update(cx, |w, cx| {
                        if let Some(index) = w.workspaces.iter().position(|ws| ws.id == id) {
                            run(w, index, window, cx)
                        }
                    });
                });
            }
            menu
        }
    }

    /// The overlap chip's list: each workspace this one shares files with,
    /// the files (opened in this workspace on click), and a conflict check.
    fn present_overlaps(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.iter().find(|w| w.id == id) else {
            return;
        };
        let path = task_registry::canonical(&workspace.root.to_string_lossy());
        let main = tasks::main_checkout_root(&path);
        let workbench = cx.entity().downgrade();
        let view = cx.new(|_| OverlapList {
            palette: self.palette.clone(),
            workbench,
            workspace_id: id,
            path,
            main: task_registry::canonical(&main),
            pairs: workspace.task.overlaps.clone(),
            conflicts: HashMap::new(),
            scroll: gpui_kit::ScrollHandle::new(),
        });
        crate::overlays::open_dialog(window, cx, move |dialog, _, _| {
            dialog
                .w(px(420.))
                .title("Changed in more than one workspace")
                .child(view.clone())
        });
    }
}

/// What the overlap chip opens.
struct OverlapList {
    palette: ChromePalette,
    workbench: gpui_kit::WeakEntity<Workbench>,
    workspace_id: u64,
    path: String,
    /// The repository's main checkout, whose changes can move into a task.
    main: String,
    pairs: Vec<Pair>,
    /// Conflict checks by pair: `None` while running, the files once done.
    conflicts: HashMap<String, Option<Vec<String>>>,
    /// The list's scroll, for its scrollbar.
    scroll: gpui_kit::ScrollHandle,
}

impl OverlapList {
    fn check(&mut self, pair: Pair, window: &mut Window, cx: &mut Context<Self>) {
        let key = pair.key();
        self.conflicts.insert(key.clone(), None);
        let work = cx
            .background_executor()
            .spawn(async move { tasks::conflicts(&pair).unwrap_or_default() });
        cx.spawn_in(window, async move |list, cx| {
            let found = work.await;
            let _ = list.update(cx, |list, cx| {
                list.conflicts.insert(key, Some(found));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for OverlapList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let mut column = div()
            .id("overlaps")
            .flex()
            .flex_col()
            .gap(px(14.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        for (n, pair) in self.pairs.clone().into_iter().enumerate() {
            let other = pair.other(&self.path).clone();
            let found = self.conflicts.get(&pair.key()).cloned();
            let mut files = div().flex().flex_col().gap(px(2.));
            for (f, file) in pair.files.iter().take(20).enumerate() {
                let conflicting = found
                    .as_ref()
                    .and_then(|f| f.as_ref())
                    .is_some_and(|c| c.contains(file));
                let target = Path::new(&self.path).join(file);
                let (workbench, id) = (self.workbench.clone(), self.workspace_id);
                files = files.child(
                    div()
                        .id(("overlap-file", n * 100 + f))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let target = target.clone();
                            let _ = workbench.update(cx, |w, cx| {
                                if let Some(index) = w.workspaces.iter().position(|ws| ws.id == id)
                                {
                                    w.activate_workspace(index, window, cx);
                                }
                                w.open_file(&target, window, cx)
                            });
                        })
                        .when(conflicting, |d| {
                            d.child(icon("triangle-alert", 10., p.danger))
                        })
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(hsla(if conflicting {
                                    p.danger
                                } else {
                                    p.text_secondary
                                }))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(file.clone()),
                        ),
                );
            }
            if pair.files.len() > 20 {
                files = files.child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(format!("…and {} more", pair.files.len() - 20)),
                );
            }
            let status: AnyElement = match found {
                None => chrome_button(
                    ("overlap-check", n),
                    "Check for Conflicts",
                    None,
                    ButtonKind::Secondary,
                    false,
                    &p,
                )
                .on_click(
                    cx.listener(move |list, _, window, cx| list.check(pair.clone(), window, cx)),
                )
                .into_any_element(),
                Some(None) => div()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
                    .child("Checking…")
                    .into_any_element(),
                Some(Some(files)) => div()
                    .text_size(px(11.))
                    .text_color(hsla(if files.is_empty() {
                        p.success
                    } else {
                        p.danger
                    }))
                    .child(if files.is_empty() {
                        "These would merge without conflicts.".to_string()
                    } else {
                        format!("{} would conflict.", files.len())
                    })
                    .into_any_element(),
            };
            let offers_move = other.path == self.main || self.path == self.main;
            let (workbench, id) = (self.workbench.clone(), self.workspace_id);
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Also changed in {}", other.name)),
                    )
                    .child(files)
                    .child(div().flex().items_center().gap(px(8.)).child(status).when(
                        offers_move,
                        |d| {
                            d.child(
                                chrome_button(
                                    ("overlap-move", n),
                                    "Move to New Task…",
                                    None,
                                    ButtonKind::Ghost,
                                    false,
                                    &p,
                                )
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = workbench.update(cx, |w, cx| {
                                        let index = w.workspaces.iter().position(|ws| ws.id == id);
                                        w.present_new_task(index, true, window, cx)
                                    });
                                }),
                            )
                        },
                    )),
            );
        }
        div()
            .relative()
            .text_color(hsla(p.text))
            .rounded(px(metrics::RADIUS))
            .child(column)
            .vertical_scrollbar(&self.scroll)
    }
}

thread_local! {
    static DRAGGING_WORKSPACE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn dragging_workspace_id(cx: &gpui_kit::App) -> Option<u64> {
    if cx.has_active_drag() {
        DRAGGING_WORKSPACE.with(std::cell::Cell::get)
    } else {
        DRAGGING_WORKSPACE.with(|c| c.set(None));
        None
    }
}

/// A sidebar workspace row being dragged to a new place.
#[derive(Clone)]
pub(crate) struct DraggedWorkspace {
    pub id: u64,
    pub group_index: usize,
    pub in_group_index: usize,
}

#[derive(Clone, Copy)]
enum DragPreviewKind {
    WorkspaceCard { collapsed: bool },
    ChildTask,
    ActivityCard,
}

#[derive(Clone)]
struct DragPreviewItem {
    icon_name: &'static str,
    icon_color: impulse_kit::chrome::Rgba,
    label: String,
    highlighted: bool,
}

/// Visual snapshot of the workspace card or task row being dragged so the
/// floating drag preview matches the actual sidebar item.
struct WorkspaceDragPreview {
    palette: Option<ChromePalette>,
    width: f32,
    active: bool,
    collapsed: bool,
    is_child: bool,
    is_activity: bool,
    icon_name: &'static str,
    name: String,
    inline_subtitle: Option<String>,
    second_line: Option<String>,
    port_label: Option<String>,
    diff: Option<(usize, usize)>,
    nested: Vec<DragPreviewItem>,
    extra_nested: usize,
}

fn spawn_workspace_drag_preview(
    workbench: &gpui_kit::WeakEntity<Workbench>,
    id: u64,
    kind: DragPreviewKind,
    cx: &mut gpui_kit::App,
) -> Entity<WorkspaceDragPreview> {
    DRAGGING_WORKSPACE.with(|c| c.set(Some(id)));
    let preview = workbench
        .update(cx, |w, cx| w.build_workspace_drag_preview(id, kind, cx))
        .unwrap_or_else(|_| WorkspaceDragPreview::empty());
    cx.new(|_| preview)
}

impl WorkspaceDragPreview {
    fn empty() -> Self {
        Self {
            palette: None,
            width: 240.,
            active: false,
            collapsed: true,
            is_child: false,
            is_activity: false,
            icon_name: "folder",
            name: String::new(),
            inline_subtitle: None,
            second_line: None,
            port_label: None,
            diff: None,
            nested: Vec::new(),
            extra_nested: 0,
        }
    }
}

impl Workbench {
    fn build_workspace_drag_preview(
        &self,
        id: u64,
        kind: DragPreviewKind,
        cx: &mut Context<Self>,
    ) -> WorkspaceDragPreview {
        const MAX_NESTED_PREVIEW: usize = 4;
        let p = self.palette.clone();
        let card_width = (self.sidebar_width(cx) - metrics::ACTIVITY_RAIL_WIDTH - 17.).max(180.);
        let Some(index) = self.workspaces.iter().position(|w| w.id == id) else {
            return WorkspaceDragPreview::empty();
        };
        let ws = &self.workspaces[index];
        let repo = crate::repository_state::RepositoryStore::summary(&ws.root, cx);
        let port_label = ws.ports.first().map(|first| {
            let extra = ws.ports.len().saturating_sub(1);
            if extra > 0 {
                format!(":{} +{extra}", first.port)
            } else {
                format!(":{}", first.port)
            }
        });
        let diff = repo
            .as_ref()
            .filter(|r| r.changed > 0)
            .map(|r| (r.added, r.removed));
        let icon_name = match (kind, ws.kind, repo.is_some()) {
            (DragPreviewKind::ChildTask, _, _) => "check",
            (_, Kind::Scratch, _) => "square-terminal",
            (_, Kind::Folder, true) => "folder-git-2",
            (_, Kind::Folder, false) => "folder",
        };

        match kind {
            DragPreviewKind::ChildTask => WorkspaceDragPreview {
                palette: Some(p),
                width: (card_width - 14.).max(166.),
                active: index == self.active,
                collapsed: false,
                is_child: true,
                is_activity: false,
                icon_name,
                name: ws.name(),
                inline_subtitle: None,
                second_line: (!ws.branch.is_empty()).then(|| ws.branch.clone()),
                port_label,
                diff,
                nested: Vec::new(),
                extra_nested: 0,
            },
            DragPreviewKind::ActivityCard => {
                let ws_counts = self.workspace_counts(index, cx);
                let mut status_parts = Vec::new();
                if ws_counts.needs_you() > 0 {
                    status_parts.push(format!("{} waiting", ws_counts.needs_you()));
                }
                if ws_counts.working > 0 {
                    status_parts.push(format!("{} working", ws_counts.working));
                }
                if ws_counts.finished > 0 {
                    status_parts.push(format!("{} finished", ws_counts.finished));
                }
                let status = if status_parts.is_empty() {
                    "Idle".to_string()
                } else {
                    status_parts.join(" · ")
                };
                WorkspaceDragPreview {
                    palette: Some(p),
                    width: card_width,
                    active: index == self.active,
                    collapsed: false,
                    is_child: false,
                    is_activity: true,
                    icon_name,
                    name: ws.name(),
                    inline_subtitle: None,
                    second_line: Some(status),
                    port_label,
                    diff,
                    nested: Vec::new(),
                    extra_nested: 0,
                }
            }
            DragPreviewKind::WorkspaceCard { collapsed } => {
                let group = self
                    .workspace_groups()
                    .into_iter()
                    .find(|(_, g)| g.contains(&index))
                    .map(|(_, g)| g)
                    .unwrap_or_else(|| vec![index]);
                let group_active = group.contains(&self.active);
                let mut all_nested = Vec::new();
                if !collapsed {
                    let agents = self.drawer_agents_in(index, cx);
                    let mut shown_terminals = std::collections::HashSet::new();
                    for agent in &agents {
                        shown_terminals.insert(agent.terminal.entity_id());
                        let (a_icon, a_color) = if agent.needs_you {
                            ("bot", p.attention)
                        } else if agent.state == AgentState::Working {
                            ("bot", p.working)
                        } else if agent.state == AgentState::Done {
                            ("check", p.success)
                        } else {
                            ("bot", p.text_tertiary)
                        };
                        all_nested.push(DragPreviewItem {
                            icon_name: a_icon,
                            icon_color: a_color,
                            label: if agent.state == AgentState::Idle {
                                agent.agent_name.clone()
                            } else {
                                agent.summary.clone()
                            },
                            highlighted: false,
                        });
                    }
                    for &ci in group.iter().skip(1) {
                        let cws = &self.workspaces[ci];
                        all_nested.push(DragPreviewItem {
                            icon_name: "check",
                            icon_color: if cws.task.merged {
                                p.success
                            } else {
                                p.text_tertiary
                            },
                            label: cws.name(),
                            highlighted: ci == self.active,
                        });
                    }
                    for (t, tab) in ws.tabs.iter().enumerate() {
                        let surface = tab.focused_surface();
                        if let Some(term) = surface.terminal() {
                            if shown_terminals.contains(&term.entity_id()) {
                                continue;
                            }
                        }
                        let active_tab = index == self.active && t == ws.active;
                        all_nested.push(DragPreviewItem {
                            icon_name: surface.icon(),
                            icon_color: if active_tab {
                                p.accent
                            } else {
                                p.text_tertiary
                            },
                            label: crate::workbench_chrome::surface_tab_title(surface, cx),
                            highlighted: active_tab,
                        });
                    }
                }
                let extra_nested = all_nested.len().saturating_sub(MAX_NESTED_PREVIEW);
                all_nested.truncate(MAX_NESTED_PREVIEW);
                let inline_subtitle = if ws.kind == Kind::Scratch {
                    Some("follows tab".into())
                } else if collapsed && !ws.branch.is_empty() {
                    Some(ws.branch.clone())
                } else {
                    None
                };
                let second_line = if !collapsed && ws.kind != Kind::Scratch && !ws.branch.is_empty()
                {
                    Some(ws.branch.clone())
                } else {
                    None
                };
                WorkspaceDragPreview {
                    palette: Some(p),
                    width: card_width,
                    active: group_active,
                    collapsed,
                    is_child: false,
                    is_activity: false,
                    icon_name,
                    name: ws.name(),
                    inline_subtitle,
                    second_line,
                    port_label,
                    diff,
                    nested: all_nested,
                    extra_nested,
                }
            }
        }
    }
}

impl Render for WorkspaceDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Some(p) = self.palette.as_ref() else {
            return div().into_any_element();
        };
        let port_pill = self.port_label.as_ref().map(|label| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .h(px(18.))
                .rounded_full()
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .child(div().size(px(6.)).rounded_full().bg(hsla(p.success)))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.5))
                        .text_color(hsla(p.text_secondary))
                        .child(label.clone()),
                )
        });

        if self.collapsed {
            return div()
                .relative()
                .w(px(self.width))
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .bg(hsla(p.overlay))
                .border_1()
                .border_color(hsla(p.accent.opacity(0.65)))
                .shadow_lg()
                .opacity(0.94)
                .font_family(crate::workbench::UI_FONT)
                .when(self.active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(hsla(p.accent)),
                    )
                })
                .child(icon("chevron-right", 12., p.text_tertiary))
                .child(icon(
                    self.icon_name,
                    13.,
                    if self.active {
                        p.accent
                    } else {
                        p.text_tertiary
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.text))
                        .child(self.name.clone()),
                )
                .when_some(self.inline_subtitle.clone(), |d, sub| {
                    d.child(
                        div()
                            .flex_shrink(1.)
                            .max_w(px(96.))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(sub),
                    )
                })
                .into_any_element();
        }

        if self.is_child || self.is_activity {
            return div()
                .relative()
                .w(px(self.width))
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(8.))
                .py(px(7.))
                .rounded(px(metrics::RADIUS))
                .overflow_hidden()
                .bg(hsla(p.overlay))
                .border_1()
                .border_color(hsla(p.accent.opacity(0.65)))
                .shadow_lg()
                .opacity(0.94)
                .font_family(crate::workbench::UI_FONT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(icon(
                            self.icon_name,
                            if self.is_child { 12. } else { 13. },
                            if self.active {
                                p.accent
                            } else {
                                p.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text))
                                .child(self.name.clone()),
                        )
                        .children(port_pill),
                )
                .when(self.second_line.is_some() || self.diff.is_some(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .pl(px(19.))
                            .min_w_0()
                            .when_some(self.second_line.clone(), |d, line| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .when(self.is_child, |d| d.font_family("JetBrains Mono"))
                                        .text_size(px(11.))
                                        .text_color(hsla(p.text_tertiary))
                                        .child(line),
                                )
                            })
                            .when_some(self.diff, |d, (added, removed)| {
                                d.child(diff_stat(added, removed, p))
                            }),
                    )
                })
                .into_any_element();
        }

        // Expanded workspace accordion card preview
        let header = div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(8.))
            .py(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .min_w_0()
                    .child(icon("chevron-down", 12., p.text_tertiary))
                    .child(icon(
                        self.icon_name,
                        13.,
                        if self.active {
                            p.accent
                        } else {
                            p.text_secondary
                        },
                    ))
                    .child(
                        div()
                            .when(self.inline_subtitle.is_none(), |d| d.flex_1().min_w_0())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text))
                            .child(self.name.clone()),
                    )
                    .when_some(self.inline_subtitle.clone(), |d, sub| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child(sub),
                        )
                    })
                    .children(port_pill)
                    .when_some(self.diff, |d, (added, removed)| {
                        d.child(diff_stat(added, removed, p))
                    }),
            )
            .when_some(self.second_line.clone(), |d, branch| {
                d.child(
                    div()
                        .pl(px(21.))
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(branch),
                )
            });

        div()
            .relative()
            .w(px(self.width))
            .flex()
            .flex_col()
            .rounded(px(metrics::RADIUS))
            .overflow_hidden()
            .bg(hsla(p.overlay))
            .border_1()
            .border_color(hsla(p.accent.opacity(0.65)))
            .shadow_lg()
            .opacity(0.94)
            .font_family(crate::workbench::UI_FONT)
            .when(self.active, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(hsla(p.accent)),
                )
            })
            .child(header)
            .when(!self.nested.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .p(px(6.))
                        .border_t_1()
                        .border_color(hsla(p.hairline))
                        .bg(hsla(p.chrome.opacity(0.65)))
                        .children(self.nested.iter().map(|item| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .h(px(metrics::ROW_HEIGHT))
                                .px(px(6.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .when(item.highlighted, |d| d.bg(hsla(p.selection)))
                                .child(icon(item.icon_name, 12., item.icon_color))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .text_size(px(11.5))
                                        .text_color(hsla(if item.highlighted {
                                            p.text
                                        } else {
                                            p.text_secondary
                                        }))
                                        .child(item.label.clone()),
                                )
                        }))
                        .when(self.extra_nested > 0, |d| {
                            d.child(
                                div()
                                    .px(px(6.))
                                    .text_size(px(10.5))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(format!("+{} more", self.extra_nested)),
                            )
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_compact_elapsed_durations() {
        assert_eq!(format_elapsed_compact(0), "0s");
        assert_eq!(format_elapsed_compact(15), "15s");
        assert_eq!(format_elapsed_compact(59), "59s");
        assert_eq!(format_elapsed_compact(60), "1m");
        assert_eq!(format_elapsed_compact(3599), "59m");
        assert_eq!(format_elapsed_compact(3600), "1h");
        assert_eq!(format_elapsed_compact(86_400), "1d");
    }

    #[test]
    fn pluralizes_apps_running_label() {
        assert_eq!(apps_running_label(0), "0 apps running");
        assert_eq!(apps_running_label(1), "1 app running");
        assert_eq!(apps_running_label(3), "3 apps running");
    }

    #[test]
    fn matches_multi_token_workspace_filter_case_insensitively() {
        let fields = ["impulse", "feature/forecast-cache", "Claude Code"];
        assert!(matches_filter_query("", &fields));
        assert!(matches_filter_query("   ", &fields));
        assert!(matches_filter_query("IMPULSE", &fields));
        assert!(matches_filter_query("forecast claude", &fields));
        assert!(!matches_filter_query("forecast codex", &fields));
    }

    #[test]
    fn picks_most_specific_single_line_agent_summary() {
        assert_eq!(
            agent_summary_text(
                Some("\n  Run cargo test  \nsecond line"),
                Some("Bash"),
                Some("Working"),
                Some("Fix cache"),
                "zsh",
                "Claude Code",
            ),
            "Run cargo test"
        );
        assert_eq!(
            agent_summary_text(None, None, None, Some("Fix cache"), "zsh", "Claude Code"),
            "Fix cache"
        );
        assert_eq!(
            agent_summary_text(None, None, None, None, "  ", "Codex"),
            "Codex"
        );
    }

    fn item(group: &str, is_task: bool) -> (String, bool) {
        (group.to_string(), is_task)
    }

    #[test]
    fn normalized_groups_keeps_primary_workspace_first() {
        let items = vec![
            item("repo-a", true),
            item("repo-b", false),
            item("repo-a", false),
            item("repo-a", true),
        ];
        assert_eq!(normalized_groups(&items), vec![vec![2, 0, 3], vec![1]]);
    }

    #[test]
    fn move_workspace_order_moves_primary_as_whole_group_and_children_within_group() {
        // [repo-a (primary), task-1, task-2, repo-b (primary)]
        let items = vec![
            item("repo-a", false),
            item("repo-a", true),
            item("repo-a", true),
            item("repo-b", false),
        ];
        // Primary moves the whole group past repo-b in one step.
        assert_eq!(move_workspace_order(&items, 0, -1), None);
        assert_eq!(move_workspace_order(&items, 0, 1), Some(vec![3, 0, 1, 2]));
        // Second group moves above repo-a group.
        assert_eq!(move_workspace_order(&items, 3, -1), Some(vec![3, 0, 1, 2]));
        assert_eq!(move_workspace_order(&items, 3, 1), None);
        // Child tasks reorder only among child slots (1..len).
        assert_eq!(move_workspace_order(&items, 1, -1), None);
        assert_eq!(move_workspace_order(&items, 1, 1), Some(vec![0, 2, 1, 3]));
        assert_eq!(move_workspace_order(&items, 2, -1), Some(vec![0, 2, 1, 3]));
        assert_eq!(move_workspace_order(&items, 2, 1), None);
    }

    #[test]
    fn drop_workspace_order_handles_groups_children_and_ends() {
        // [repo-a (primary), task-1, task-2, repo-b (primary), scratch]
        let items = vec![
            item("repo-a", false),
            item("repo-a", true),
            item("repo-a", true),
            item("repo-b", false),
            item("scratch", false),
        ];
        // Dragging repo-a down onto repo-b lands after repo-b.
        assert_eq!(
            drop_workspace_order(&items, 0, 3),
            Some(vec![3, 0, 1, 2, 4])
        );
        // Dragging scratch up onto repo-a lands before repo-a.
        assert_eq!(
            drop_workspace_order(&items, 4, 0),
            Some(vec![4, 0, 1, 2, 3])
        );
        // Dragging scratch up onto a child task of repo-a moves scratch to repo-a's group slot.
        assert_eq!(
            drop_workspace_order(&items, 4, 1),
            Some(vec![4, 0, 1, 2, 3])
        );
        // Dragging task-2 onto task-1 swaps them inside repo-a.
        assert_eq!(
            drop_workspace_order(&items, 2, 1),
            Some(vec![0, 2, 1, 3, 4])
        );
        // Dragging task-2 onto its own parent header moves it to first child slot.
        assert_eq!(
            drop_workspace_order(&items, 2, 0),
            Some(vec![0, 2, 1, 3, 4])
        );
        // Dragging task-1 (already first child) onto parent header is a no-op.
        assert_eq!(drop_workspace_order(&items, 1, 0), None);
        // Dragging primary onto its own child is a no-op.
        assert_eq!(drop_workspace_order(&items, 0, 1), None);
        // Dropping into empty space at bottom moves group to end.
        assert_eq!(
            drop_workspace_at_end_order(&items, 0),
            Some(vec![3, 4, 0, 1, 2])
        );
        assert_eq!(drop_workspace_at_end_order(&items, 4), None);
    }
}
