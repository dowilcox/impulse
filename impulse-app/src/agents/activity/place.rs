//! Where Agent Activity is in the window: one view, over the content of
//! whichever tab shows, or pinned in a split or a tab; and the titlebar's
//! Agents menu with its button, beside the view's own.
//!
//! Over the content it's no tab: opening and closing it changes nothing
//! underneath, and whatever goes to a tab, a file or a workspace
//! (`Workbench::leave_agent_activity`) puts it away, with its state kept.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    deferred, div, point, prelude::*, px, size, AnyElement, App, Bounds, Context, Entity, EntityId,
    FocusHandle, FontWeight, MouseButton, MouseDownEvent, Pixels, Role, Window,
};
use impulse_kit::agents::counts::{agent_need, AgentCounts};
use impulse_kit::agents::state_machine::AgentState;
use impulse_kit::chrome::metrics;
use impulse_kit::git::task_registry;
use impulse_kit::keybindings::{display_for, Platform};
use impulse_kit::layout_tree::SplitAxis;

use super::rows::{Mode, RowKey};
use super::{AgentActivityView, Placement};
use crate::agents::messages as agent_messages;
use crate::settings::store::SettingsStore;
use crate::util::tabular_figures;
use crate::workbench::chrome::parts::Part;
use crate::workbench::chrome::{hsla, icon, icon_button, tooltip, with_shortcut};
use crate::workbench::workspace::{PaneId, Surface, Workspace};
use crate::workbench::Workbench;

/// Agent Activity's icon: its tree of agents.
pub(crate) const ACTIVITY_ICON: &str = "list-tree";

const MENU_WIDTH: f32 = 460.;
const MENU_MAX_HEIGHT: f32 = 560.;
const MENU_MARGIN: f32 = 8.;
/// Between the button and the menu under it.
const MENU_GAP: f32 = 4.;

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
    /// The sidebar panel that was active before Agent Activity opened.
    prev_panel: Option<crate::workbench::SidebarPanel>,
    /// The workspace and tab it's over.
    over: Option<(u64, Option<u64>)>,
    back: Option<Back>,
    menu: Option<Entity<AgentActivityView>>,
    menu_open: bool,
    menu_back: Option<FocusHandle>,
    /// Where the titlebar's button and the workbench were painted, in the
    /// window. The workbench isn't at the window's corner where Impulse
    /// draws the window's frame, with a shadow around it.
    button: Rc<Cell<Bounds<Pixels>>>,
    area: Rc<Cell<Bounds<Pixels>>>,
}

/// Where the menu goes in the workbench (`area`), measured from its top
/// left: under `button`, their right edges in line, whole in what the window
/// shows. `button` and `area` are in the window; `rows` is the height of
/// what the menu lists.
fn menu_place(area: Bounds<Pixels>, button: Bounds<Pixels>, rows: f32) -> Bounds<Pixels> {
    let (across, down) = (f32::from(area.size.width), f32::from(area.size.height));
    let width = MENU_WIDTH.min(across - 2. * MENU_MARGIN).max(0.);
    let left = (f32::from(button.right() - area.left()) - width)
        .min(across - width - MENU_MARGIN)
        .max(MENU_MARGIN);
    let top = f32::from(button.bottom() - area.top()) + MENU_GAP;
    // Its border is outside what the rows need.
    let height = (rows + 2.)
        .min(MENU_MAX_HEIGHT)
        .min(down - top - MENU_MARGIN)
        .max(0.);
    Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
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
            if self.panel != crate::workbench::SidebarPanel::Activity {
                self.activity.prev_panel = Some(self.panel);
            }
            self.panel = crate::workbench::SidebarPanel::Activity;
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
            if self.panel != crate::workbench::SidebarPanel::Activity {
                self.activity.prev_panel = Some(self.panel);
            }
            self.panel = crate::workbench::SidebarPanel::Activity;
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
        if self.panel == crate::workbench::SidebarPanel::Activity {
            self.panel = self
                .activity
                .prev_panel
                .take()
                .unwrap_or(crate::workbench::SidebarPanel::Workspaces);
        }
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
        if self.panel == crate::workbench::SidebarPanel::Activity {
            self.panel = self
                .activity
                .prev_panel
                .take()
                .unwrap_or(crate::workbench::SidebarPanel::Workspaces);
        }
        let Some(back) = self.activity.back.take() else {
            cx.notify();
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
        let was_open = self.activity.open;
        self.activity.open = false;
        self.activity.menu_open = false;
        self.activity.back = None;
        self.activity.menu_back = None;
        let prev = self.activity.prev_panel.take();
        if was_open && self.panel == crate::workbench::SidebarPanel::Activity {
            self.panel = prev.unwrap_or(crate::workbench::SidebarPanel::Workspaces);
        }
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
        let prev_panel = open.then(|| self.activity.prev_panel.take()).flatten();
        let panel = self.panel;
        change(self, window, cx);
        if open {
            self.activity.open = true;
            self.activity.back = back;
            self.activity.prev_panel = prev_panel;
            self.panel = panel;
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
        let back = self.activity.back.take();
        let prev_panel = self.activity.prev_panel.take();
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
        self.activity.back = back;
        self.activity.prev_panel = prev_panel;
        self.panel = crate::workbench::SidebarPanel::Activity;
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

    /// Tells where the workbench is in the window (`ActivityPlace::area`).
    pub(crate) fn measure_area(&self) -> AnyElement {
        let area = self.activity.area.clone();
        gpui_kit::canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element()
    }

    /// The bottom of the view's controls in the workbench, while they're
    /// where the toasts come up.
    pub(crate) fn activity_controls_bottom(&self, cx: &App) -> Option<f32> {
        let bottom = self.visible_activity()?.read(cx).controls_bottom(cx)
            - f32::from(self.activity.area.get().top());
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
    pub(crate) fn agents_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self
            .activity
            .menu
            .as_ref()
            .filter(|_| self.activity.menu_open)?;
        let p = &self.palette;
        let (area, button) = (self.activity.area.clone(), self.activity.button.clone());
        let at = (area.get(), button.get());
        let place = menu_place(at.0, at.1, menu.read(cx).menu_height(cx));
        let over_button = button.clone();
        // Both were measured in the frame before: when this one moved them
        // (the window's size, the button's label), the menu follows.
        let workbench = cx.weak_entity();
        let follow = gpui_kit::canvas(
            move |_, window, cx| {
                if (area.get(), button.get()) != at {
                    window.defer(cx, move |_, cx| {
                        let _ = workbench.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0();
        let panel = div()
            .id("agents-menu")
            .absolute()
            .left(place.left())
            .top(place.top())
            .w(place.size.width)
            .h(place.size.height)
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
            .child(follow)
            .child(crate::ui::overlays::probe());
        Some(deferred(panel).with_priority(3).into_any_element())
    }

    /// The titlebar's button for Agent Activity itself, without the menu in
    /// between: what its command does.
    #[allow(dead_code)]
    pub(crate) fn activity_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.visible_activity().is_some();
        icon_button(
            "activity-button",
            ACTIVITY_ICON,
            with_shortcut("Agent Activity", "agent_activity", cx),
            24.,
            13.,
            shown,
            &self.palette,
        )
        .aria_label("Agent Activity")
        .aria_toggled(shown.into())
        // The keyboard stays where it is until the view takes it, and comes
        // back there.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(cx.listener(|w, _, window, cx| w.run_command("agent_activity", window, cx)))
        .into_any_element()
    }
}

/// One live status segment shown inside the titlebar's Agents status pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentsPillSegment {
    Waiting(usize),
    Working(usize),
    Finished(usize),
}

impl AgentsPillSegment {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Waiting(n) => format!("{n} waiting"),
            Self::Working(n) => format!("{n} working"),
            Self::Finished(n) => format!("{n} finished"),
        }
    }
}

/// Ordered live status segments for the titlebar's Agents status pill.
pub(crate) fn agents_pill_segments(counts: AgentCounts) -> Vec<AgentsPillSegment> {
    let mut segments = Vec::with_capacity(3);
    let waiting = counts.needs_you();
    if waiting > 0 {
        segments.push(AgentsPillSegment::Waiting(waiting));
    }
    if counts.working > 0 {
        segments.push(AgentsPillSegment::Working(counts.working));
    }
    if counts.finished > 0 {
        segments.push(AgentsPillSegment::Finished(counts.finished));
    }
    segments
}

/// Whether the titlebar's Agents status pill should be rendered: shown whenever
/// any agent is waiting, working, or finished, or while its popover is open so
/// the open menu stays anchored.
pub(crate) fn show_agents_pill(counts: AgentCounts, menu_open: bool) -> bool {
    menu_open || !agents_pill_segments(counts).is_empty()
}

/// The titlebar's button for the Agents menu: a `28px` framed pill showing
/// combined live status segments (`N waiting · N working · N finished`), hidden
/// when idle unless its popover is open.
impl Workbench {
    pub(crate) fn agents_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = &self.palette;
        let counts = self.agent_counts(cx);
        let open = self.activity.menu_open;
        if !show_agents_pill(counts, open) {
            return None;
        }
        let segments = agents_pill_segments(counts);
        let summary = counts.summary();
        let spoken = match &summary {
            Some(summary) => format!("Agents, {summary}"),
            None => "Agents".to_string(),
        };
        let tip = match summary {
            Some(summary) => format!("Show agents: {summary}"),
            None => "Show agents".to_string(),
        };
        let place = self.activity.button.clone();
        let hover_bg = p.panel.mix(p.text, 0.06);
        let mut pill = div()
            .id("agents-button")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(if open { p.raised } else { p.panel }))
            .border_1()
            .border_color(hsla(if open { p.hairline_strong } else { p.hairline }))
            .cursor_pointer()
            .text_size(px(12.))
            .font_features(tabular_figures())
            .whitespace_nowrap()
            .when(!open, |d| {
                d.hover(move |s| s.bg(hsla(hover_bg)).border_color(hsla(p.hairline_strong)))
            })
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
            );

        if segments.is_empty() {
            // Keep an open popover cleanly anchored even if the last item resolved.
            pill = pill
                .child(icon("bot", 13., p.text_secondary))
                .child(div().text_color(hsla(p.text_secondary)).child("Agents"));
        } else {
            for (idx, seg) in segments.into_iter().enumerate() {
                if idx > 0 {
                    pill = pill.child(div().text_color(hsla(p.text_tertiary)).child("·"));
                }
                match seg {
                    AgentsPillSegment::Waiting(n) => {
                        pill = pill.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(crate::agents::views::status_dot(6., p.attention))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(p.attention))
                                        .child(AgentsPillSegment::Waiting(n).label()),
                                ),
                        );
                    }
                    AgentsPillSegment::Working(n) => {
                        pill = pill.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(crate::agents::views::working_ring(10., 1.5, p))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(p.text))
                                        .child(AgentsPillSegment::Working(n).label()),
                                ),
                        );
                    }
                    AgentsPillSegment::Finished(n) => {
                        pill = pill.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .when(idx == 0, |d| {
                                    d.child(crate::agents::views::status_dot(6., p.success))
                                })
                                .child(
                                    div()
                                        .text_color(hsla(p.success))
                                        .child(AgentsPillSegment::Finished(n).label()),
                                ),
                        );
                    }
                }
            }
        }
        Some(pill.into_any_element())
    }
}

impl Workbench {
    /// The middle of the Agents button, or of Agent Activity's after it, in
    /// the window.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_titlebar_button(&self, activity: bool) -> (f32, f32) {
        let button = self.activity.button.get();
        let middle = f32::from(button.center().x);
        // 4 between them, and half of its 24.
        let after = f32::from(button.right()) + 4. + 12.;
        let x = if activity { after } else { middle };
        (x, f32::from(button.center().y))
    }

    /// Where the open menu and its button are in the window, and whether
    /// Impulse draws the window's frame.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_agents_menu(&self, window: &Window) -> Option<serde_json::Value> {
        let rect = |b: Bounds<Pixels>| [b.left(), b.top(), b.right(), b.bottom()].map(f32::from);
        let menu = crate::debug_snapshot::overlay_bounds(window);
        self.activity.menu_open.then(|| {
            serde_json::json!({
                "button": rect(self.activity.button.get()),
                "menu": menu.map(rect),
                "area": rect(self.activity.area.get()),
                "ownFrame": crate::workbench::window_frame::is_ours(window),
            })
        })
    }
}

impl AgentActivityView {
    /// The menu opens at the top, with the first row selected.
    fn open_afresh(&mut self, cx: &mut Context<Self>) {
        self.ui = Default::default();
        self.set_in_detail(false, cx);
        self.moved_at = None;
        self.refresh_now(cx);
        self.content.update(cx, |content, _| {
            content.list.scroll_to(gpui_kit::ListOffset::default())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f32, top: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
    }

    /// The menu in the window, for a workbench at `area` whose button ends
    /// `right` before its right edge and 32 under its top.
    fn in_window(area: Bounds<Pixels>, right: f32, rows: f32) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let button = rect(
            f32::from(area.right()) - right - 60.,
            f32::from(area.top()) + 8.,
            60.,
            24.,
        );
        let menu = menu_place(area, button, rows);
        (button, Bounds::new(area.origin + menu.origin, menu.size))
    }

    #[test]
    fn the_menu_hangs_from_its_button_wherever_the_workbench_is() {
        for area in [
            // The whole window: macOS, a window manager's frame, maximized.
            rect(0., 0., 1200., 800.),
            // A shadow and a border around it.
            rect(21., 21., 1158., 758.),
            // Tiled to the left and the top, then to the right and bottom.
            rect(0., 0., 579., 779.),
            rect(21., 21., 1179., 779.),
        ] {
            let (button, menu) = in_window(area, 90., 300.);
            assert_eq!(menu.right(), button.right(), "{area:?}");
            assert_eq!(menu.top(), button.bottom() + px(MENU_GAP), "{area:?}");
            assert_eq!(menu.size, size(px(MENU_WIDTH), px(302.)), "{area:?}");
        }
    }

    #[test]
    fn the_menu_stays_in_what_the_window_shows() {
        let inset = rect(21., 21., 360., 400.);
        let (_, menu) = in_window(inset, 90., 900.);
        assert_eq!(menu.left(), inset.left() + px(MENU_MARGIN));
        assert_eq!(menu.right(), inset.right() - px(MENU_MARGIN));
        assert_eq!(menu.bottom(), inset.bottom() - px(MENU_MARGIN));

        // Wide enough for the menu, but not to the left of the button.
        let area = rect(21., 21., 520., 800.);
        let (_, menu) = in_window(area, 200., 900.);
        assert_eq!(menu.left(), area.left() + px(MENU_MARGIN));
        assert_eq!(menu.size, size(px(MENU_WIDTH), px(MENU_MAX_HEIGHT)));

        // A button at the very edge.
        let (_, menu) = in_window(area, 0., 100.);
        assert_eq!(menu.right(), area.right() - px(MENU_MARGIN));
    }

    #[test]
    fn a_window_without_room_gives_no_negative_size() {
        let menu = menu_place(rect(0., 0., 10., 20.), rect(0., 0., 5., 18.), 100.);
        assert_eq!(menu.size, size(px(0.), px(0.)));
    }

    #[test]
    fn agents_pill_hides_when_idle_unless_menu_open() {
        let idle = AgentCounts::default();
        assert!(agents_pill_segments(idle).is_empty());
        assert!(!show_agents_pill(idle, false));
        assert!(show_agents_pill(idle, true));
    }

    #[test]
    fn agents_pill_combines_waiting_working_and_finished_segments() {
        let mut counts = AgentCounts::default();
        counts.add_agent(AgentState::NeedsInput, false);
        counts.add_agent(AgentState::Working, false);
        counts.add_agent(AgentState::Done, false);
        counts.requests = 1;
        assert!(show_agents_pill(counts, false));
        let segs = agents_pill_segments(counts);
        assert_eq!(
            segs,
            vec![
                AgentsPillSegment::Waiting(2),
                AgentsPillSegment::Working(1),
                AgentsPillSegment::Finished(1),
            ]
        );
        let labels: Vec<String> = segs.into_iter().map(AgentsPillSegment::label).collect();
        assert_eq!(labels, vec!["2 waiting", "1 working", "1 finished"]);

        let mut working_and_done = AgentCounts::default();
        working_and_done.add_agent(AgentState::Working, false);
        working_and_done.add_agent(AgentState::Done, false);
        let labels: Vec<String> = agents_pill_segments(working_and_done)
            .into_iter()
            .map(AgentsPillSegment::label)
            .collect();
        assert_eq!(labels, vec!["1 working", "1 finished"]);
    }
}
