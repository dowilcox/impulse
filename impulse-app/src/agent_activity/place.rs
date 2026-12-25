//! Where Agent Activity is in the window: one view, over the content of
//! whichever tab shows, or pinned in a split or a tab; and the titlebar's
//! Agents menu with its button.
//!
//! Over the content it's no tab: opening and closing it changes nothing
//! underneath, and whatever goes to a tab, a file or a workspace
//! (`Workbench::leave_agent_activity`) puts it away, with its state kept.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    deferred, div, prelude::*, px, AnyElement, App, Bounds, Context, Entity, EntityId, FocusHandle,
    FontWeight, MouseButton, MouseDownEvent, Pixels, Role, Window,
};
use impulse_kit::agents::counts::{agent_need, needs_you_label, AgentCounts};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::metrics;
use impulse_kit::git::task_registry;
use impulse_kit::keybindings::{display_for, Platform};
use impulse_kit::layout_tree::SplitAxis;

use super::rows::{Mode, RowKey};
use super::{AgentActivityView, Placement};
use crate::agent_messages;
use crate::settings_store::SettingsStore;
use crate::workbench::Workbench;
use crate::workbench_chrome::parts::Part;
use crate::workbench_chrome::{hsla, icon, tooltip};
use crate::workspace::{PaneId, Surface, Workspace};

const MENU_WIDTH: f32 = 460.;
const MENU_MAX_HEIGHT: f32 = 560.;
const MENU_MARGIN: f32 = 8.;

/// Controls ending below this are a pane's further down, not at the top
/// where the toasts are.
const TOP_CONTROLS: f32 = 320.;

/// Where a pinned view goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pin {
    Split,
    Tab,
}

/// What the user was at before going to the view.
struct Back {
    workspace: u64,
    tab: Option<u64>,
    pane: Option<PaneId>,
    focus: Option<FocusHandle>,
}

#[derive(Default)]
pub(crate) struct ActivityPlace {
    /// The window's one view, made when it's first opened.
    view: Option<Surface>,
    /// Shown over the content.
    open: bool,
    /// The workspace and tab it's over.
    over: Option<(u64, Option<u64>)>,
    back: Option<Back>,
    menu: Option<Entity<AgentActivityView>>,
    menu_open: bool,
    menu_back: Option<FocusHandle>,
    /// Where the titlebar's button was painted.
    button: Rc<Cell<Bounds<Pixels>>>,
}

/// What the command does, by where the view is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Showing {
    /// Over the content.
    Over,
    /// Pinned, with the keyboard in it.
    PinnedFocused,
    /// Pinned somewhere else.
    Pinned,
    Nowhere,
}

/// The keys of the `agent_activity` command.
pub(super) fn activity_shortcut(cx: &App) -> String {
    let overrides = &SettingsStore::get(cx).keybinding_overrides;
    display_for("agent_activity", overrides, Platform::current()).unwrap_or_default()
}

fn is_activity(surface: &Surface) -> bool {
    matches!(surface, Surface::AgentActivity(_))
}

/// The counts of the agents in `workspaces`, without the requests and
/// Finish tabs, and how many other terminals want attention.
fn count_agents<'a>(
    workspaces: impl Iterator<Item = &'a Workspace>,
    cx: &App,
) -> (AgentCounts, usize) {
    let mut counts = AgentCounts::default();
    let mut others = 0;
    for terminal in workspaces
        .flat_map(|w| w.all_surfaces())
        .filter_map(Surface::terminal)
    {
        let tracker = &terminal.read(cx).agent;
        let state = tracker.state().filter(|s| *s != AgentState::Exited);
        let held = state.is_some() && agent_messages::held_for_draft(&tracker.id).is_some();
        if let Some(state) = state {
            counts.add_agent(state, held);
        }
        let counted = state.and_then(|s| agent_need(s, held)).is_some();
        others += usize::from(tracker.needs_attention && !counted);
    }
    (counts, others)
}

impl Workbench {
    // MARK: Counts

    /// How many agents, requests and tasks of the window there are, and
    /// need the user: the one count the button, the menu, the view, the
    /// sidebar and the badge show.
    pub(crate) fn agent_counts(&self, cx: &App) -> AgentCounts {
        self.attention(cx).0
    }

    /// `agent_counts`, and the terminals that want attention besides (a
    /// finished agent nobody looked at, a bell).
    pub(crate) fn attention(&self, cx: &App) -> (AgentCounts, usize) {
        let (mut counts, others) = count_agents(self.workspaces.iter(), cx);
        counts.requests = self.agent_requests.len();
        counts.finish_ready = self.finish_ready_items(cx).len();
        (counts, others)
    }

    /// The counts of one workspace's agents.
    pub(crate) fn workspace_counts(&self, index: usize, cx: &App) -> AgentCounts {
        count_agents(self.workspaces.get(index).into_iter(), cx).0
    }

    /// Everything in a repository's workspaces that wants attention, for its
    /// collapsed heading. `repository` is its main checkout.
    pub(crate) fn attention_in(
        &self,
        group: &[usize],
        repository: Option<&str>,
        cx: &App,
    ) -> usize {
        let workspaces = || group.iter().filter_map(|&i| self.workspaces.get(i));
        let (mut counts, others) = count_agents(workspaces(), cx);
        counts.finish_ready = workspaces()
            .flat_map(|w| w.all_surfaces())
            .filter(|s| matches!(s, Surface::TaskFinish(v) if v.read(cx).pending_info().is_some()))
            .count();
        counts.requests = repository.map_or(0, |r| {
            self.agent_requests
                .count_for_repository(&task_registry::canonical(r))
        });
        counts.needs_you() + others
    }

    // MARK: The view

    /// The window's one view.
    pub(crate) fn activity_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AgentActivityView> {
        if let Some(Surface::AgentActivity(view)) = &self.activity.view {
            return view.clone();
        }
        let (palette, workbench) = (self.palette.clone(), cx.entity().downgrade());
        let view = cx.new(|cx| AgentActivityView::new(palette, workbench, Mode::Full, window, cx));
        self.activity.view = Some(Surface::AgentActivity(view.clone()));
        view
    }

    /// The view while it's over the content: what has the window's focus.
    pub(crate) fn activity_surface(&self) -> Option<&Surface> {
        self.activity.view.as_ref().filter(|_| self.activity.open)
    }

    /// The workspace, tab and pane it's pinned in.
    fn pinned_activity(&self) -> Option<(usize, usize, PaneId)> {
        self.workspaces.iter().enumerate().find_map(|(w, ws)| {
            ws.tabs
                .iter()
                .enumerate()
                .find_map(|(t, tab)| tab.pane_of(is_activity).map(|pane| (w, t, pane)))
        })
    }

    fn showing_activity(&self) -> Showing {
        if self.activity.open {
            return Showing::Over;
        }
        match self.pinned_activity() {
            Some(_) if self.focused_surface().is_some_and(is_activity) => Showing::PinnedFocused,
            Some(_) => Showing::Pinned,
            None => Showing::Nowhere,
        }
    }

    /// Whether the view (or menu) `id` is on screen.
    pub(super) fn shows_activity(&self, id: EntityId) -> bool {
        if self.activity.menu.as_ref().map(Entity::entity_id) == Some(id) {
            return self.activity.menu_open;
        }
        if self.activity.open {
            return true;
        }
        let Some(tab) = self.workspace().active_tab() else {
            return false;
        };
        match tab.zoomed.and_then(|z| tab.panes.get(&z)) {
            Some(zoomed) => is_activity(zoomed),
            None => tab.panes.values().any(is_activity),
        }
    }

    /// The view on screen, wherever it is.
    fn visible_activity(&self) -> Option<&Entity<AgentActivityView>> {
        match &self.activity.view {
            Some(Surface::AgentActivity(view)) if self.shows_activity(view.entity_id()) => {
                Some(view)
            }
            _ => None,
        }
    }

    /// Part of `Seen`: what the titlebar shows of it.
    pub(crate) fn activity_shown(&self) -> (bool, bool) {
        (self.activity.menu_open, self.visible_activity().is_some())
    }

    fn remember_place(&mut self, window: &Window, cx: &App) {
        // From the menu, back to what was there before it.
        let focus = if self.activity.menu_open {
            self.activity.menu_back.take()
        } else if self.command_palette.read(cx).visible {
            None
        } else {
            window.focused(cx)
        };
        let tab = self.workspace().active_tab();
        self.activity.back = Some(Back {
            workspace: self.workspace().id,
            tab: tab.map(|t| t.id),
            pane: tab.map(|t| t.focused),
            focus,
        });
    }

    /// The `agent_activity` command: open it or go to it; there already,
    /// back to what was there before.
    pub(crate) fn toggle_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.showing_activity() {
            Showing::Over => self.close_agent_activity(window, cx),
            Showing::PinnedFocused => self.go_back_from_activity(window, cx),
            Showing::Pinned | Showing::Nowhere => {
                self.open_agent_activity(window, cx);
            }
        }
    }

    /// Show it over the content, or go to where it's pinned.
    pub(crate) fn open_agent_activity(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AgentActivityView> {
        let view = self.activity_view(window, cx);
        if self.showing_activity() == Showing::Nowhere {
            self.remember_place(window, cx);
            self.close_agents_menu(false, window, cx);
            self.activity.open = true;
            self.activity_stays();
            view.update(cx, |v, cx| v.set_placement(Placement::Full, cx));
            self.focus_active(window, cx);
            let shown = view.clone();
            window.defer(cx, move |window, cx| {
                shown.update(cx, |view, cx| {
                    view.refresh_now(cx);
                    view.quiet_toasts(window, cx);
                })
            });
        } else if let Some((w, t, pane)) = self.pinned_activity() {
            if !self.focused_surface().is_some_and(is_activity) {
                self.remember_place(window, cx);
            }
            self.close_agents_menu(false, window, cx);
            if self.active != w {
                self.activate_workspace(w, window, cx);
            }
            let workspace = &mut self.workspaces[w];
            workspace.active = t;
            let tab = &mut workspace.tabs[t];
            tab.focused = pane;
            if tab.zoomed.is_some_and(|z| z != pane) {
                tab.zoomed = None;
            }
            self.focus_active(window, cx);
        } else {
            self.close_agents_menu(false, window, cx);
        }
        cx.notify();
        view
    }

    /// Put it away: the content is as it was, the keyboard where it was.
    pub(crate) fn close_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.activity.open {
            return;
        }
        self.activity.open = false;
        let back = self.activity.back.take();
        let tab = self.workspace().active_tab().map(|t| t.id);
        let same = back
            .as_ref()
            .is_some_and(|b| b.workspace == self.workspace().id && b.tab == tab);
        match back.and_then(|b| b.focus).filter(|_| same) {
            Some(focus) => window.focus(&focus, cx),
            None => self.focus_active(window, cx),
        }
        cx.notify();
    }

    /// From the pinned view to the tab and pane before it, if it's still
    /// there.
    fn go_back_from_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(back) = self.activity.back.take() else {
            return;
        };
        let place = self
            .workspaces
            .iter()
            .position(|w| w.id == back.workspace)
            .and_then(|w| {
                let tabs = &self.workspaces[w].tabs;
                let t = tabs.iter().position(|t| Some(t.id) == back.tab)?;
                Some((w, t))
            });
        let Some((w, t)) = place else {
            return;
        };
        if self.active != w {
            self.activate_workspace(w, window, cx);
        }
        self.workspaces[w].active = t;
        let tab = &mut self.workspaces[w].tabs[t];
        if let Some(pane) = back.pane.filter(|p| tab.panes.contains_key(p)) {
            tab.focused = pane;
        }
        match back.focus {
            Some(focus) => window.focus(&focus, cx),
            None => self.focus_active(window, cx),
        }
        cx.notify();
    }

    /// Something else is to be shown: put the view and the menu away. The
    /// caller moves the focus.
    pub(crate) fn leave_agent_activity(&mut self, cx: &mut Context<Self>) {
        if !self.activity.open && !self.activity.menu_open {
            return;
        }
        self.activity.open = false;
        self.activity.menu_open = false;
        self.activity.back = None;
        self.activity.menu_back = None;
        cx.notify();
    }

    /// It stays over whatever tab is there now: the one it was over closed
    /// by itself.
    pub(crate) fn activity_stays(&mut self) {
        let workspace = self.workspace();
        self.activity.over = Some((workspace.id, workspace.active_tab().map(|t| t.id)));
    }

    /// Run `change`, which may close tabs or a workspace under the view,
    /// and keep the view over what's left.
    pub(crate) fn under_activity(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        let open = self.activity.open;
        let back = open.then(|| self.activity.back.take()).flatten();
        change(self, window, cx);
        if open {
            self.activity.open = true;
            self.activity.back = back;
            self.activity_stays();
            self.focus_active(window, cx);
        }
    }

    /// Before a frame: another tab or workspace came up some way that
    /// didn't say so.
    pub(crate) fn check_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.activity.open {
            return;
        }
        let workspace = self.workspace();
        let now = (workspace.id, workspace.active_tab().map(|t| t.id));
        if self.activity.over != Some(now) {
            self.leave_agent_activity(cx);
            let workbench = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = workbench.update(cx, |w, cx| w.focus_active(window, cx));
            });
        }
    }

    /// Keep it in a split beside the tab it's over, or in a tab.
    pub(crate) fn pin_agent_activity(
        &mut self,
        pin: Pin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pinned_activity().is_some() {
            return;
        }
        let view = self.activity_view(window, cx);
        let surface = Surface::AgentActivity(view.clone());
        self.activity.open = false;
        match pin {
            Pin::Split if self.workspace().active_tab().is_some() => {
                self.split_focused(surface, SplitAxis::Horizontal, window, cx)
            }
            _ => {
                let index = self.active;
                self.add_tab(index, surface, window, cx)
            }
        }
        view.update(cx, |v, cx| v.set_placement(Placement::Pinned, cx));
    }

    /// Out of its pane, and over the content again.
    pub(crate) fn unpin_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((w, t, pane)) = self.pinned_activity() else {
            return;
        };
        if !self.workspaces[w].tabs[t].remove(pane) {
            let removed = self.workspaces[w].tabs.remove(t);
            self.active = w;
            self.after_tab_removed(t, removed.opener, window, cx);
        }
        self.activity.back = None;
        self.open_agent_activity(window, cx);
        // Not to the pane that's gone.
        if let Some(back) = &mut self.activity.back {
            back.focus = None;
        }
    }

    /// The bottom of the view's controls, while they're where the toasts
    /// come up.
    pub(crate) fn activity_controls_bottom(&self, cx: &App) -> Option<f32> {
        let bottom = self.visible_activity()?.read(cx).controls_bottom(cx);
        (bottom < TOP_CONTROLS).then_some(bottom)
    }

    /// Whether the user sees the row of `key` now, in the view or the menu
    /// of the window in front. Both are read again first.
    pub(crate) fn activity_shows_row(
        workbench: &Entity<Self>,
        key: &RowKey,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        // A snapshot run's window is never the one in front.
        #[cfg(debug_assertions)]
        let in_front = window.is_window_active() || crate::debug_snapshot::is_active();
        #[cfg(not(debug_assertions))]
        let in_front = window.is_window_active();
        if !in_front {
            return false;
        }
        let views: Vec<Entity<AgentActivityView>> = {
            let w = workbench.read(cx);
            let menu = w.activity.menu.as_ref().filter(|_| w.activity.menu_open);
            menu.or(w.visible_activity()).into_iter().cloned().collect()
        };
        views.iter().any(|view| {
            view.update(cx, |view, cx| {
                view.refresh_now(cx);
                view.shows_row(key, cx)
            })
        })
    }

    pub(crate) fn activity_views(&self) -> Vec<Entity<AgentActivityView>> {
        let view = match &self.activity.view {
            Some(Surface::AgentActivity(view)) => Some(view.clone()),
            _ => None,
        };
        view.into_iter().chain(self.activity.menu.clone()).collect()
    }

    /// The menu while it's open, else the view while it's on screen.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_activity(&self) -> Option<Entity<AgentActivityView>> {
        let menu = self
            .activity
            .menu
            .as_ref()
            .filter(|_| self.activity.menu_open);
        menu.or(self.visible_activity()).cloned()
    }

    // MARK: The menu

    pub(crate) fn toggle_agents_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity.menu_open {
            return self.close_agents_menu(true, window, cx);
        }
        let menu = match &self.activity.menu {
            Some(menu) => menu.clone(),
            None => {
                let (palette, workbench) = (self.palette.clone(), cx.entity().downgrade());
                let menu =
                    cx.new(|cx| AgentActivityView::new(palette, workbench, Mode::Menu, window, cx));
                self.activity.menu = Some(menu.clone());
                menu
            }
        };
        self.activity.menu_back = window.focused(cx);
        self.activity.menu_open = true;
        self.refresh_part(Part::Titlebar, cx);
        // Read before it's first drawn, so it opens at its height.
        window.defer(cx, move |window, cx| {
            menu.update(cx, |menu, cx| {
                menu.open_afresh(cx);
                menu.quiet_toasts(window, cx);
                window.focus(&menu.focus, cx);
            });
        });
        cx.notify();
    }

    pub(crate) fn close_agents_menu(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.activity.menu_open {
            return;
        }
        self.activity.menu_open = false;
        let back = self.activity.menu_back.take();
        if restore_focus {
            match back {
                Some(focus) => window.focus(&focus, cx),
                None => self.focus_active(window, cx),
            }
        }
        self.refresh_part(Part::Titlebar, cx);
        cx.notify();
    }

    /// The open menu, under its button.
    pub(crate) fn agents_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self
            .activity
            .menu
            .as_ref()
            .filter(|_| self.activity.menu_open)?;
        let p = &self.palette;
        let (button, size) = (self.activity.button.get(), window.viewport_size());
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let wide = MENU_WIDTH.min(width - 2. * MENU_MARGIN);
        let left = (f32::from(button.right()) - wide)
            .min(width - wide - MENU_MARGIN)
            .max(MENU_MARGIN);
        let top = f32::from(button.bottom()) + 6.;
        let tall = menu
            .read(cx)
            .menu_height(cx)
            .min(MENU_MAX_HEIGHT)
            .min(height - top - MENU_MARGIN);
        let over_button = self.activity.button.clone();
        let panel = div()
            .id("agents-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(wide))
            // Its border is outside what the rows need.
            .h(px(tall + 2.))
            .occlude()
            .rounded(px(metrics::RADIUS + 2.))
            .border_1()
            .border_color(hsla(p.hairline_strong))
            .bg(hsla(p.raised))
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(move |w, event: &MouseDownEvent, window, cx| {
                // The button's own click closes it.
                if !over_button.get().contains(&event.position) {
                    w.close_agents_menu(true, window, cx);
                }
            }))
            .child(menu.clone())
            .child(crate::overlays::probe());
        Some(deferred(panel).with_priority(3).into_any_element())
    }

    /// The titlebar's one way to the agents: how many need the user, else
    /// how many finished, else how many work; an icon while nothing runs.
    pub(crate) fn agents_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let counts = self.agent_counts(cx);
        let (face, label, color) = if counts.needs_you() > 0 {
            (
                icon("bot", 13., p.attention).into_any_element(),
                needs_you_label(counts.needs_you()),
                p.attention,
            )
        } else if counts.finished > 0 {
            (
                icon("bot", 13., p.success).into_any_element(),
                Some(format!("{} finished", counts.finished)),
                p.text_secondary,
            )
        } else if counts.working > 0 {
            (
                crate::agent_views::working_ring(11., 1.5, p),
                Some(format!("{} working", counts.working)),
                p.text_secondary,
            )
        } else {
            (
                icon("bot", 13., p.text_secondary).into_any_element(),
                None,
                p.text_secondary,
            )
        };
        let summary = counts.summary();
        let spoken = match &summary {
            Some(summary) => format!("Agents, {summary}"),
            None => "Agents".to_string(),
        };
        let mut tip = match summary {
            Some(summary) => format!("Show agents: {summary}"),
            None => "Show agents".to_string(),
        };
        let shortcut = activity_shortcut(cx);
        if !shortcut.is_empty() {
            tip.push_str(&format!("\nAgent Activity opens with {shortcut}"));
        }
        let open = self.activity.menu_open;
        let place = self.activity.button.clone();
        div()
            .id("agents-button")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .h(px(24.))
            .min_w(px(24.))
            .when(label.is_some(), |d| d.px(px(8.)))
            .rounded(px(metrics::RADIUS))
            .cursor_pointer()
            .when(open, |d| d.bg(hsla(p.hover)))
            .hover(|s| s.bg(hsla(p.hover)))
            .role(Role::Button)
            .aria_label(spoken)
            .aria_expanded(open)
            // The keyboard stays where it is until the menu takes it.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|w, _, window, cx| w.toggle_agents_menu(window, cx)))
            .when(!open, |d| d.tooltip(tooltip(tip)))
            .child(
                gpui_kit::canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(face)
            .children(label.map(|label| {
                div()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(color))
                    .child(label)
            }))
            .into_any_element()
    }
}

impl AgentActivityView {
    /// The menu opens at the top, with the first row selected.
    fn open_afresh(&mut self, cx: &mut Context<Self>) {
        self.ui = Default::default();
        self.moved_at = None;
        self.refresh_now(cx);
        self.content.update(cx, |content, _| {
            content.list.scroll_to(gpui_kit::ListOffset::default())
        });
    }
}
