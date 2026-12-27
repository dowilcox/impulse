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

use crate::agents::requests::{PendingRequestSummary, RequestKind};
use crate::agents::views::working_ring;
use crate::editor::markdown_view::MONO;
use crate::tasks;
use crate::terminal::view::TerminalView;
use crate::ui::context_menu::{MenuSpec, RightClickMenu as _};
use crate::util::tabular_figures;
use crate::workbench::chrome::parts::Part;
use crate::workbench::chrome::{
    chrome_button, diff_stat, drawer_filter_input, hsla, icon, tooltip, tracked, ButtonKind,
};
use crate::workbench::workspace::{Kind, Surface, Workspace};
use crate::workbench::Workbench;

/// A context menu entry: a title and what it does to the workspace (by id),
/// or a separator.
type MenuAction = Rc<dyn Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>)>;

fn action(
    f: impl Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>) + 'static,
) -> Option<MenuAction> {
    Some(Rc::new(f))
}

/// Which section a workspace belongs to in the Activity Scope drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityScopeBucket {
    NeedsAction,
    Active,
    Idle,
}

/// Per-workspace activity summary for the Activity Scope drawer, combining
/// terminal agents, queued approval requests, pending Finish Task tabs, and
/// live listening dev server ports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceActivitySummary {
    pub waiting: usize,
    pub working: usize,
    pub finished: usize,
    pub ports: usize,
    pub bucket: ActivityScopeBucket,
    pub waiting_subtitle: Option<String>,
}

fn requester_actor(requester: &str) -> Option<&str> {
    let head = requester
        .split(" in ")
        .next()
        .unwrap_or(requester)
        .split(" · ")
        .next()
        .unwrap_or(requester)
        .trim();
    (!head.is_empty()).then_some(head)
}

fn request_reason(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::NewTask => "new task",
        RequestKind::SendMessage => "message",
        RequestKind::ArchiveTask => "archive task",
        RequestKind::OpenWorkspace => "open workspace",
        RequestKind::CloseWorkspace => "close workspace",
    }
}

/// Whether queued `request` belongs to the workspace at `canonical_root`.
pub(crate) fn request_matches_workspace(
    request: &PendingRequestSummary,
    canonical_root: &str,
    ws_name: &str,
    all_canonical_roots: &[String],
    is_group_primary: bool,
    common_main_root: Option<&str>,
) -> bool {
    match request.repository.as_deref() {
        Some(repo) if repo == canonical_root => true,
        Some(repo) => {
            is_group_primary
                && common_main_root == Some(repo)
                && !all_canonical_roots.iter().any(|r| r == repo)
        }
        None => !ws_name.is_empty() && request.requester.contains(ws_name),
    }
}

/// Toggle the Activity Scope drawer's idle workspaces collapse state and return
/// the new collapsed flag.
pub(crate) fn toggle_activity_idle_collapsed(collapsed: &mut bool) -> bool {
    *collapsed = !*collapsed;
    *collapsed
}

/// Pure classifier for Activity Scope partitioning and contextual waiting
/// subtitle generation (e.g. `"Claude Code · finish task"`,
/// `"Antigravity · new task & message"`, `"Codex · permission"`).
pub(crate) fn classify_workspace_activity(
    requests: &[&PendingRequestSummary],
    finish_requesters: &[Option<&str>],
    blocked_agents: &[(&str, bool)],
    held_agents: &[&str],
    working: usize,
    finished: usize,
    ports: usize,
) -> WorkspaceActivitySummary {
    let waiting =
        requests.len() + finish_requesters.len() + blocked_agents.len() + held_agents.len();
    let bucket = if waiting > 0 {
        ActivityScopeBucket::NeedsAction
    } else if working > 0 || finished > 0 || ports > 0 {
        ActivityScopeBucket::Active
    } else {
        ActivityScopeBucket::Idle
    };

    let waiting_subtitle = if waiting == 0 {
        None
    } else {
        let mut actor: Option<String> = None;
        let mut reasons: Vec<&'static str> = Vec::new();
        let mut push_reason = |who: Option<&str>, reason: &'static str| {
            if actor.is_none() {
                actor = who.and_then(requester_actor).map(str::to_string);
            }
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        };
        for req in requests {
            push_reason(Some(req.requester.as_str()), request_reason(req.kind));
        }
        for req in finish_requesters {
            push_reason(*req, "finish task");
        }
        for &(name, is_permission) in blocked_agents {
            push_reason(
                Some(name),
                if is_permission {
                    "permission"
                } else {
                    "needs input"
                },
            );
        }
        for &name in held_agents {
            push_reason(Some(name), "held message");
        }
        let joined = match reasons.as_slice() {
            [] => String::new(),
            [only] => (*only).to_string(),
            [first, second] => format!("{first} & {second}"),
            [first, second, rest @ ..] => format!("{first}, {second} & {} more", rest.len()),
        };
        if joined.is_empty() {
            None
        } else {
            Some(match actor {
                Some(who) => format!("{who} · {joined}"),
                None => joined,
            })
        }
    };

    WorkspaceActivitySummary {
        waiting,
        working,
        finished,
        ports,
        bucket,
        waiting_subtitle,
    }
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
                let held = crate::agents::messages::held_for_draft(&tracker.id).is_some();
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
        let repo = crate::git::repository_state::RepositoryStore::summary(&workspace.root, cx);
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
                        crate::workbench::chrome::surface_tab_title(tab.focused_surface(), cx);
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
            let repo = crate::git::repository_state::RepositoryStore::summary(&primary_ws.root, cx);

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
                                    let repo = crate::git::repository_state::RepositoryStore::state(
                                        &root, cx,
                                    );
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

    /// Accurate per-workspace activity summary including terminal agents,
    /// queued approval requests, pending Finish Task tabs, and live ports.
    pub(super) fn workspace_activity_summary(
        &self,
        index: usize,
        is_group_primary: bool,
        all_canonical_roots: &[String],
        requests: &[PendingRequestSummary],
        cx: &gpui_kit::App,
    ) -> WorkspaceActivitySummary {
        let Some(ws) = self.workspaces.get(index) else {
            return WorkspaceActivitySummary {
                waiting: 0,
                working: 0,
                finished: 0,
                ports: 0,
                bucket: ActivityScopeBucket::Idle,
                waiting_subtitle: None,
            };
        };
        let canonical_root = task_registry::canonical(&ws.root.to_string_lossy());
        let common_main = ws
            .task
            .common_dir
            .as_deref()
            .and_then(|d| Path::new(d).parent())
            .map(|p| task_registry::canonical(&p.to_string_lossy()));
        let ws_name = ws.name();
        let matching_requests: Vec<&PendingRequestSummary> = requests
            .iter()
            .filter(|req| {
                request_matches_workspace(
                    req,
                    &canonical_root,
                    &ws_name,
                    all_canonical_roots,
                    is_group_primary,
                    common_main.as_deref(),
                )
            })
            .collect();

        let mut finish_requesters_owned: Vec<Option<String>> = Vec::new();
        for surface in ws.all_surfaces() {
            if let Surface::TaskFinish(view) = surface {
                if let Some(info) = view.read(cx).pending_info() {
                    finish_requesters_owned.push(info.requester);
                }
            }
        }
        let finish_requesters: Vec<Option<&str>> = finish_requesters_owned
            .iter()
            .map(|r| r.as_deref())
            .collect();

        let mut blocked_owned: Vec<(String, bool)> = Vec::new();
        let mut held_owned: Vec<String> = Vec::new();
        let mut working = 0usize;
        let mut finished = 0usize;
        for terminal in ws.all_surfaces().filter_map(Surface::terminal) {
            let view = terminal.read(cx);
            let tracker = &view.agent;
            let Some(state) = tracker.state().filter(|s| *s != AgentState::Exited) else {
                continue;
            };
            let agent_name = tracker
                .agent
                .as_ref()
                .map(|a| a.display_name.clone())
                .unwrap_or_else(|| "Agent".into());
            let held = crate::agents::messages::held_for_draft(&tracker.id).is_some();
            if state == AgentState::NeedsInput {
                let is_perm =
                    tracker.requested_tool().is_some() || tracker.last_permission_detail.is_some();
                blocked_owned.push((agent_name, is_perm));
            } else if held {
                held_owned.push(agent_name);
            } else if state == AgentState::Working {
                working += 1;
            } else if state == AgentState::Done {
                finished += 1;
            }
        }
        let blocked_refs: Vec<(&str, bool)> = blocked_owned
            .iter()
            .map(|(n, perm)| (n.as_str(), *perm))
            .collect();
        let held_refs: Vec<&str> = held_owned.iter().map(String::as_str).collect();

        classify_workspace_activity(
            &matching_requests,
            &finish_requesters,
            &blocked_refs,
            &held_refs,
            working,
            finished,
            ws.ports.len(),
        )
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

        let all_canonical_roots: Vec<String> = self
            .workspaces
            .iter()
            .map(|ws| task_registry::canonical(&ws.root.to_string_lossy()))
            .collect();
        let requests = self.agent_requests.summaries();

        let drop_color = hsla(p.selection);
        let drop_accent = hsla(p.accent);
        let dragging_id = dragging_workspace_id(cx);
        let workbench_weak = cx.entity().downgrade();
        let groups = self.workspace_groups();
        let last_group_idx = groups.len().saturating_sub(1);

        struct ScopedWorkspace {
            group_idx: usize,
            in_group_idx: usize,
            idx: usize,
            summary: WorkspaceActivitySummary,
        }

        let mut needs_action: Vec<ScopedWorkspace> = Vec::new();
        let mut active_ws: Vec<ScopedWorkspace> = Vec::new();
        let mut idle_ws: Vec<ScopedWorkspace> = Vec::new();

        for (group_idx, (_, group)) in groups.into_iter().enumerate() {
            for (in_group_idx, idx) in group.into_iter().enumerate() {
                let summary = self.workspace_activity_summary(
                    idx,
                    in_group_idx == 0,
                    &all_canonical_roots,
                    &requests,
                    cx,
                );
                let item = ScopedWorkspace {
                    group_idx,
                    in_group_idx,
                    idx,
                    summary,
                };
                match item.summary.bucket {
                    ActivityScopeBucket::NeedsAction => needs_action.push(item),
                    ActivityScopeBucket::Active => active_ws.push(item),
                    ActivityScopeBucket::Idle => idle_ws.push(item),
                }
            }
        }

        let build_card = |item: &ScopedWorkspace, cx: &mut Context<Self>| -> AnyElement {
            let idx = item.idx;
            let group_idx = item.group_idx;
            let in_group_idx = item.in_group_idx;
            let ws = &self.workspaces[idx];
            let id = ws.id;
            let is_child_task = in_group_idx > 0;
            let dragging_self = dragging_id == Some(id);
            let drag_wb = workbench_weak.clone();
            let ws_name = ws.name();
            let is_active = idx == self.active;
            let is_filtered = activity_open && active_filter == Some(id);
            let card_selected = is_filtered || (!activity_open && is_active);
            let repo = crate::git::repository_state::RepositoryStore::summary(&ws.root, cx);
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
            let is_waiting = item.summary.waiting > 0;
            let waiting = item.summary.waiting;
            let working = item.summary.working;
            let finished = item.summary.finished;

            let row2_left = if is_waiting {
                let subtitle = item
                    .summary
                    .waiting_subtitle
                    .clone()
                    .unwrap_or_else(|| "Needs action".into());
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_secondary))
                    .child(subtitle)
                    .into_any_element()
            } else if working > 0 || finished > 0 {
                let mut parts = div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .text_size(px(11.));
                let mut added_part = false;
                if working > 0 {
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
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_secondary))
                    .child(apps_running_label(item.summary.ports))
                    .into_any_element()
            };

            div()
                .id(("activity-ws", id))
                .role(gpui_kit::Role::ListItem)
                .aria_label(ws_name.clone())
                .relative()
                .overflow_hidden()
                .flex()
                .flex_none()
                .flex_col()
                .gap(px(3.))
                .px(px(9.))
                .py(px(7.))
                .rounded(px(metrics::RADIUS))
                .border_1()
                .when(dragging_self, |d| d.opacity(0.35))
                .when(card_selected, |d| {
                    d.bg(hsla(p.accent.opacity(0.10)))
                        .border_color(hsla(p.accent.opacity(0.40)))
                        .hover(|s| s.border_color(hsla(p.accent.opacity(0.70))))
                })
                .when(!card_selected, |d| {
                    d.bg(hsla(p.content.opacity(0.60)))
                        .border_color(hsla(p.hairline))
                        .hover(|s| s.border_color(hsla(p.hairline_strong)))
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
                                .child(ws_name),
                        )
                        .when(is_waiting, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_features(tabular_figures())
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.attention))
                                    .child(format!("{waiting} waiting")),
                            )
                        })
                        .when(!is_waiting, |d| d.children(port_badge)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .pl(px(19.))
                        .min_w_0()
                        .child(row2_left)
                        .children(
                            repo.as_ref()
                                .filter(|r| r.changed > 0)
                                .map(|r| diff_stat(r.added, r.removed, p)),
                        ),
                )
                .right_click_menu(self.workspace_menu(idx, cx))
                .into_any_element()
        };

        let needs_action_cards: Vec<AnyElement> = needs_action
            .iter()
            .map(|item| build_card(item, cx))
            .collect();
        let active_cards: Vec<AnyElement> =
            active_ws.iter().map(|item| build_card(item, cx)).collect();

        let idle_chips: Vec<AnyElement> = if self.activity_idle_collapsed {
            Vec::new()
        } else {
            idle_ws
                .iter()
                .map(|item| {
                    let idx = item.idx;
                    let ws = &self.workspaces[idx];
                    let id = ws.id;
                    let ws_name = ws.name();
                    let is_active = idx == self.active;
                    let is_filtered = activity_open && active_filter == Some(id);
                    let chip_selected = is_filtered || (!activity_open && is_active);
                    div()
                        .id(("activity-ws", id))
                        .role(gpui_kit::Role::ListItem)
                        .aria_label(ws_name.clone())
                        .max_w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .border_1()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .when(chip_selected, |d| {
                            d.bg(hsla(p.accent.opacity(0.12)))
                                .border_color(hsla(p.accent))
                                .text_color(hsla(p.text))
                        })
                        .when(!chip_selected, |d| {
                            d.bg(hsla(p.content))
                                .border_color(hsla(p.hairline))
                                .text_color(hsla(p.text_secondary))
                                .hover(|s| {
                                    s.border_color(hsla(p.hairline_strong))
                                        .text_color(hsla(p.text))
                                })
                        })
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
                        .right_click_menu(self.workspace_menu(idx, cx))
                        .child(ws_name)
                        .into_any_element()
                })
                .collect()
        };

        let all_selected = activity_open && active_filter.is_none();
        let all_summary = if total_waiting > 0 {
            format!("{total_waiting} waiting")
        } else {
            let mut parts: Vec<String> = Vec::new();
            if total_working > 0 {
                parts.push(format!("{total_working} working"));
            }
            if counts.finished > 0 {
                parts.push(format!("{} finished", counts.finished));
            }
            if total_apps > 0 {
                parts.push(apps_running_label(total_apps));
            }
            if parts.is_empty() {
                "All idle".to_string()
            } else {
                parts.join(" · ")
            }
        };
        let has_above_idle = !needs_action_cards.is_empty() || !active_cards.is_empty();
        let idle_count = idle_ws.len();
        let idle_collapsed = self.activity_idle_collapsed;

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.panel))
            // Drawer Header (36px, border-b hairline)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .h(px(metrics::DRAWER_HEADER_HEIGHT))
                    .px(px(10.))
                    .border_b_1()
                    .border_color(hsla(p.hairline))
                    .child(
                        tracked("ACTIVITY SCOPE")
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(p.text_tertiary)),
                    )
                    .when(total_waiting > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .bg(hsla(p.raised))
                                .border_1()
                                .border_color(hsla(p.hairline))
                                .font_family(MONO)
                                .font_features(tabular_figures())
                                .text_size(px(11.))
                                .text_color(hsla(p.attention))
                                .child(format!("{total_waiting} waiting")),
                        )
                    }),
            )
            // Compact All Workspaces Selector Row
            .child(
                div()
                    .id("activity-all-workspaces")
                    .role(gpui_kit::Role::Button)
                    .aria_label("All Workspaces")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .mx(px(8.))
                    .mt(px(8.))
                    .mb(px(6.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(metrics::RADIUS))
                    .border_1()
                    .when(all_selected, |d| {
                        d.bg(hsla(p.raised)).border_color(hsla(p.accent))
                    })
                    .when(!all_selected, |d| {
                        d.bg(hsla(p.content.opacity(0.60)))
                            .border_color(hsla(p.hairline))
                            .hover(|s| s.border_color(hsla(p.hairline_strong)))
                    })
                    .cursor_pointer()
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
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("layers", 13., p.accent))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(p.text))
                                    .child("All Workspaces"),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_features(tabular_figures())
                            .text_size(px(11.))
                            .text_color(hsla(if total_waiting > 0 {
                                p.text_secondary
                            } else {
                                p.text_tertiary
                            }))
                            .child(all_summary),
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
                            .when(!needs_action_cards.is_empty(), |d| {
                                d.child(
                                    div().px(px(4.)).pt(px(4.)).pb(px(1.)).child(
                                        tracked("NEEDS ACTION")
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(p.text_tertiary)),
                                    ),
                                )
                                .children(needs_action_cards)
                            })
                            .when(!active_cards.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px(px(4.))
                                        .pt(px(if needs_action.is_empty() { 4. } else { 8. }))
                                        .pb(px(1.))
                                        .child(
                                            tracked("ACTIVE")
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hsla(p.text_tertiary)),
                                        ),
                                )
                                .children(active_cards)
                            })
                            .when(idle_count > 0, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .flex_col()
                                        .gap(px(6.))
                                        .when(has_above_idle, |d| {
                                            d.mt(px(6.))
                                                .pt(px(8.))
                                                .border_t_1()
                                                .border_color(hsla(p.hairline))
                                        })
                                        .when(!has_above_idle, |d| d.pt(px(4.)))
                                        .child(
                                            div()
                                                .id("activity-idle-toggle")
                                                .role(gpui_kit::Role::Button)
                                                .aria_label("Idle Workspaces")
                                                .aria_expanded(!idle_collapsed)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(6.))
                                                .px(px(4.))
                                                .py(px(2.))
                                                .rounded(px(metrics::RADIUS_SMALL))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(hsla(p.hover)))
                                                .on_click(cx.listener(|w, _, _, cx| {
                                                    toggle_activity_idle_collapsed(
                                                        &mut w.activity_idle_collapsed,
                                                    );
                                                    w.refresh_part(Part::Workspaces, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.))
                                                        .child(icon(
                                                            if idle_collapsed {
                                                                "chevron-right"
                                                            } else {
                                                                "chevron-down"
                                                            },
                                                            12.,
                                                            p.text_tertiary,
                                                        ))
                                                        .child(
                                                            tracked("IDLE WORKSPACES")
                                                                .text_size(px(11.))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(hsla(p.text_tertiary)),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .font_family(MONO)
                                                        .font_features(tabular_figures())
                                                        .text_size(px(11.))
                                                        .text_color(hsla(p.text_tertiary))
                                                        .child(idle_count.to_string()),
                                                ),
                                        )
                                        .when(!idle_collapsed, |d| {
                                            d.child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap(px(4.))
                                                    .px(px(4.))
                                                    .children(idle_chips),
                                            )
                                        }),
                                )
                            })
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

mod commands;
#[allow(unused_imports)]
pub(crate) use commands::DraggedWorkspace;
#[allow(unused_imports)]
use commands::*;

#[cfg(test)]
mod tests;
