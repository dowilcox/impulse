//! Agent Activity: what every agent of the window does and what needs the
//! user, in one tree, with the selected row in full beside it. The window
//! has one, shown over the tab (`place.rs`) or kept in a split or tab. The
//! titlebar's Agents menu is the same list, shorter and without the detail.
//!
//! `snapshot` reads the window into plain `Facts`, `rows` makes the rows
//! and their actions of them, `render` draws the list and the bars, and
//! `detail` what's beside it.
//!
//! What keeps drawing cheap:
//! - Everything is read outside `render`, so no terminal or store is
//!   something the view depends on, and only when `agent_messages` says
//!   something changed (bursts are read once) or an age shown turns.
//! - `diff_hunks` splices only the rows that changed into the list; no row
//!   knows its position, so one added above leaves the others as they are.
//! - The list, the bars and the detail are views kept as drawn. The working
//!   rings (`ActivityRings`) and the fading scrollbar (`ActivityScrollbar`)
//!   are painted beside them, so turning and fading draw none of it again.

mod detail;
mod model;
mod overlaps;
mod place;
mod prose;
mod render;
mod rows;
mod snapshot;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use futures::FutureExt as _;
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollbarHandle};
use gpui_kit::{
    canvas, div, prelude::*, px, AnyElement, App, Bounds, ClipboardItem, ContentMask, Context,
    Entity, EntityId, FocusHandle, KeyDownEvent, ListState, Pixels, Point, Role, Size,
    StyleRefinement, Subscription, Task, WeakEntity, Window,
};
use impulse_kit::chrome::{ChromePalette, Rgba as KitRgba};

use self::detail::{ActivityDetail, DetailData};
use self::model::next_age_tick;
use self::render::{
    act_for_key, ActivityBar, ActivityContent, BarKind, BarState, FOOTER_HEIGHT, HEADER_HEIGHT,
};
use self::rows::{
    is_finished, list, Act, AgentEntry, Facts, ListUi, Mode, RepoScope, Row, SectionKey,
};
use self::snapshot::ActivityCache;
use crate::agents::composer::{AgentComposer, ComposerEvent};
use crate::agents::messages as agent_messages;
use crate::terminal::view::TerminalView;
use crate::workbench::chrome::parts::kept;
use crate::workbench::chrome::{hsla, icon, icon_button, paint_ring_in};
use crate::workbench::workspace::Surface;
use crate::workbench::Workbench;

pub(crate) use self::place::{ActivityPlace, Pin, ACTIVITY_ICON};
pub(crate) use self::rows::{shown_text, RowKey};

/// Short coalescing window so bursts of parallel subagent hook events collapse
/// into a single snapshot rebuild and repaint.
const COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// A spinning ring's bounds recorded during `ActivityContent` paint and
/// rendered by the sibling `ActivityRings` overlay.
pub(crate) struct ActivityRing {
    pub bounds: Bounds<Pixels>,
    pub mask: ContentMask<Pixels>,
    pub color: KitRgba,
    pub line_width: f32,
}

pub(crate) type Rings = Rc<RefCell<Vec<ActivityRing>>>;

/// Sibling overlay view that paints every visible working ring at the current
/// `ring_turn()` without invalidating `ActivityContent`'s cached subtree.
struct ActivityRings {
    rings: Rings,
}

impl Render for ActivityRings {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rings = self.rings.clone();
        gpui_kit::canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let turn = crate::agents::views::ring_turn();
                for ring in rings.borrow().iter() {
                    window.with_content_mask(Some(ring.mask), |window| {
                        paint_ring_in(
                            ring.bounds,
                            None,
                            ring.color,
                            ring.line_width,
                            turn,
                            window,
                            cx,
                        )
                    });
                }
            },
        )
        .absolute()
        .size_0()
    }
}

/// Shared `ScrollbarHandle` adapter around `ListState` so scrollbar hover and
/// 2-second fade-out animations at 60–144 FPS notify ONLY `ActivityScrollbar`,
/// while active thumb drags / track clicks mark `scroll_dirty` so
/// `AgentActivityView` refreshes `ActivityContent` synchronously with zero lag.
#[derive(Clone)]
struct SharedListScroll {
    list: ListState,
    scroll_dirty: Rc<Cell<bool>>,
    dragging: Rc<Cell<bool>>,
}

impl ScrollbarHandle for SharedListScroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        ListState::viewport_bounds(&self.list)
    }

    fn offset(&self) -> Point<Pixels> {
        self.list.scroll_px_offset_for_scrollbar()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        if self.list.scroll_px_offset_for_scrollbar() != offset {
            self.list.set_offset_from_scrollbar(offset);
            self.scroll_dirty.set(true);
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        self.viewport_bounds().size + self.list.max_offset_for_scrollbar().into()
    }

    fn start_drag(&self) {
        self.dragging.set(true);
        self.list.scrollbar_drag_started();
    }

    fn end_drag(&self) {
        self.dragging.set(false);
        self.scroll_dirty.set(true);
        self.list.scrollbar_drag_ended();
    }
}

/// The list's scrollbar, beside the kept list.
pub(crate) struct ActivityScrollbar {
    handle: SharedListScroll,
}

impl Render for ActivityScrollbar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Without an id it has no hitbox over the rows; only the bar's own
        // narrow edge does.
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .vertical_scrollbar(&self.handle)
    }
}

/// Narrower than this, the detail takes the list's place.
const WIDE: f32 = 760.;

/// A key that acts, pressed this soon after the selection moved by itself,
/// was meant for the row that was there.
const SETTLE: Duration = Duration::from_millis(400);

/// Where a view is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    /// Over the window's content.
    Full,
    /// In a pane.
    Pinned,
    /// The titlebar's menu.
    Menu,
}

/// Writing a message to an agent, under the list and the detail.
struct Writing {
    terminal: WeakEntity<TerminalView>,
    to: String,
    composer: Entity<AgentComposer>,
    /// It wasn't sent, as the agent waits for an answer.
    refused: bool,
    _subscription: Subscription,
}

pub struct AgentActivityView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    workbench: WeakEntity<Workbench>,
    view_id: EntityId,
    mode: Mode,
    placement: Placement,
    content: Entity<ActivityContent>,
    header: Entity<ActivityBar>,
    footer: Entity<ActivityBar>,
    detail: Entity<ActivityDetail>,
    detail_scrollbar: Entity<ActivityScrollbar>,
    detail_scroll_dirty: Rc<Cell<bool>>,
    detail_scroll_dragging: Rc<Cell<bool>>,
    scrollbar: Entity<ActivityScrollbar>,
    rings: Entity<ActivityRings>,
    scroll_dirty: Rc<Cell<bool>>,
    scroll_dragging: Rc<Cell<bool>>,
    cache: ActivityCache,
    facts: Facts,
    ui: ListUi,
    /// The detail has the keyboard's arrows; in a narrow view it's shown
    /// instead of the list.
    in_detail: bool,
    /// The view's width, as last laid out.
    width: Rc<Cell<f32>>,
    /// Where its controls at the top end, for the toasts to stay below.
    header_bottom: Rc<Cell<f32>>,
    detail_bottom: Rc<Cell<f32>>,
    /// The selection moved without the user.
    moved_at: Option<Instant>,
    writing: Option<Writing>,
    last_revision: (u64, u64),
    in_refresh_loop: bool,
    has_spinners: bool,
    running: Vec<Instant>,
    ages: Vec<Instant>,
    message_ages: Vec<SystemTime>,
    dirty: bool,
    was_visible: bool,
    wake_tx: async_channel::Sender<()>,
    _refresh: Option<Task<()>>,
    spinner: Option<Task<()>>,
    _focus_out: Option<Subscription>,
}

impl AgentActivityView {
    pub(crate) fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rings_buf: Rings = Default::default();
        let list = ActivityContent::new_list_state();
        let scroll_dirty = Rc::new(Cell::new(false));
        let scroll_dragging = Rc::new(Cell::new(false));
        let handle = SharedListScroll {
            list: list.clone(),
            scroll_dirty: scroll_dirty.clone(),
            dragging: scroll_dragging.clone(),
        };
        let scrollbar = cx.new(|_| ActivityScrollbar { handle });
        // The wheel scrolls inside the list: the bar beside it follows.
        let bar = scrollbar.downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            let _ = bar.update(cx, |_, cx| cx.notify());
        });

        let host = cx.weak_entity();
        let content = cx.new(|_| {
            ActivityContent::new(
                palette.clone(),
                host.clone(),
                scrollbar.downgrade(),
                mode,
                list,
                rings_buf.clone(),
            )
        });
        let placement = match mode {
            Mode::Full => Placement::Full,
            Mode::Menu => Placement::Menu,
        };
        let state = BarState {
            counts: Default::default(),
            apps_running: 0,
            scope: RepoScope::All,
            workspace_filter: None,
            workspace_filter_name: None,
            repositories: 0,
            current_repo: None,
            hidden_messages: 0,
            show_hidden: false,
            placement,
            shortcut: String::new(),
        };
        let bar = |kind| ActivityBar {
            kind,
            state: state.clone(),
            palette: palette.clone(),
            host: host.clone(),
        };
        let header = cx.new(|_| bar(BarKind::Header));
        let footer = cx.new(|_| bar(BarKind::Footer));
        let detail_bottom = Rc::new(Cell::new(0.));
        let detail_list = ActivityDetail::new_list_state();
        let detail_scroll_dirty = Rc::new(Cell::new(false));
        let detail_scroll_dragging = Rc::new(Cell::new(false));
        let detail_handle = SharedListScroll {
            list: detail_list.clone(),
            scroll_dirty: detail_scroll_dirty.clone(),
            dragging: detail_scroll_dragging.clone(),
        };
        let detail_scrollbar = cx.new(|_| ActivityScrollbar {
            handle: detail_handle,
        });
        let detail_bar = detail_scrollbar.downgrade();
        detail_list.set_scroll_handler(move |_, _, cx| {
            let _ = detail_bar.update(cx, |_, cx| cx.notify());
        });
        let detail = cx.new(|_| {
            ActivityDetail::new(
                palette.clone(),
                host.clone(),
                detail_bottom.clone(),
                detail_list,
                detail_scrollbar.downgrade(),
            )
        });
        let rings = cx.new(|_| ActivityRings { rings: rings_buf });
        let (wake_tx, wake_rx) = async_channel::bounded(1);
        let focus = cx.focus_handle();
        // A menu goes away with the keyboard.
        let focus_out = (mode == Mode::Menu).then(|| {
            cx.on_focus_out(&focus, window, |view, _, window, cx| {
                view.with_workbench(window, cx, |w, window, cx| {
                    w.close_agents_menu(false, window, cx)
                });
            })
        });

        let mut view = Self {
            palette,
            focus,
            workbench,
            view_id: cx.entity_id(),
            mode,
            placement,
            content,
            header,
            footer,
            detail,
            detail_scrollbar,
            detail_scroll_dirty,
            detail_scroll_dragging,
            scrollbar,
            rings,
            scroll_dirty,
            scroll_dragging,
            cache: ActivityCache::default(),
            facts: Facts::default(),
            ui: ListUi::default(),
            in_detail: false,
            width: Rc::new(Cell::new(0.)),
            header_bottom: Rc::new(Cell::new(0.)),
            detail_bottom,
            moved_at: None,
            writing: None,
            last_revision: (0, 0),
            in_refresh_loop: false,
            has_spinners: false,
            running: Vec::new(),
            ages: Vec::new(),
            message_ages: Vec::new(),
            dirty: true,
            was_visible: true,
            wake_tx,
            _refresh: None,
            spinner: None,
            _focus_out: focus_out,
        };
        view.sync_detail_place(cx);
        view.start_refresh(wake_rx, cx);
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match &self.writing {
            Some(writing) => writing
                .composer
                .read(cx)
                .editor
                .read(cx)
                .focus_handle()
                .clone(),
            None => self.focus.clone(),
        };
        window.focus(&handle, cx);
    }

    /// The keyboard back to the list.
    pub(crate) fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn set_placement(&mut self, placement: Placement, cx: &mut Context<Self>) {
        if self.placement != placement {
            self.placement = placement;
            self.show_bars(cx);
            cx.notify();
        }
    }

    /// On screen: over the window's content, in the active tab, or as the
    /// open menu.
    pub(crate) fn is_visible(&self, cx: &App) -> bool {
        self.workbench
            .upgrade()
            .is_some_and(|w| w.read(cx).shows_activity(self.view_id))
    }

    fn should_spin(&self, window: &Window) -> bool {
        self.has_spinners
            && window.is_window_active()
            && !crate::settings::display_options::reduce_motion()
    }

    fn is_wide(&self) -> bool {
        self.width.get() >= WIDE
    }

    /// The detail is on show: beside the list, or in its place.
    fn shows_detail(&self, cx: &App) -> bool {
        self.mode == Mode::Full
            && self.ui.selected.as_ref().is_some_and(RowKey::has_detail)
            && (self.is_wide() || self.in_detail)
            && !matches!(self.content.read(cx).rows.first(), Some(Row::Empty) | None)
    }

    /// Where its controls at the top end, in the window.
    pub(crate) fn controls_bottom(&self, cx: &App) -> f32 {
        let detail = if self.shows_detail(cx) {
            self.detail_bottom.get()
        } else {
            0.
        };
        self.header_bottom.get().max(detail)
    }

    /// Whether the row of `key` can be seen now: a toast about it would say
    /// it twice.
    pub(crate) fn shows_row(&self, key: &RowKey, cx: &App) -> bool {
        if !self.is_wide() && self.shows_detail(cx) {
            return self.ui.selected.as_ref() == Some(key);
        }
        let content = self.content.read(cx);
        let index = content
            .rows
            .iter()
            .position(|row| row.key().as_ref() == Some(key));
        index.is_some_and(|index| content.is_on_show(index))
    }

    /// The toasts about rows on show said it already.
    fn quiet_toasts(&self, window: &mut Window, cx: &mut Context<Self>) {
        let requests = self.facts.requests.iter().map(|r| RowKey::Request(r.id));
        let finishes = self.facts.finishes.iter().map(|f| RowKey::Finish(f.view));
        for key in requests.chain(finishes) {
            if self.shows_row(&key, cx) {
                crate::ui::toasts::dismiss_about(&key, window, cx);
            }
        }
    }

    pub(crate) fn menu_height(&self, cx: &App) -> f32 {
        HEADER_HEIGHT + FOOTER_HEIGHT + self.content.read(cx).height()
    }

    // MARK: Reading

    /// Read the window again and show it. Not while the workbench is being
    /// changed: it's read here.
    pub(crate) fn refresh_now(&mut self, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbench.upgrade() else {
            return;
        };
        self.dirty = false;
        self.was_visible = true;
        self.last_revision = agent_messages::activity_view_revision();
        self.facts = snapshot::read(workbench.read(cx), &mut self.cache, cx);
        if let Some(id) = self.ui.workspace_filter {
            if !self.facts.open_workspaces.is_empty()
                && !self.facts.open_workspaces.iter().any(|w| w.id == id)
            {
                self.ui.workspace_filter = None;
                let wb = workbench.clone();
                gpui_kit::App::defer(cx, move |cx| {
                    wb.update(cx, |w, cx| {
                        w.refresh_part(crate::workbench::chrome::parts::Part::Workspaces, cx);
                    });
                });
            }
        }
        self.relist(cx);
    }

    /// The rows again, of what was last read.
    fn relist(&mut self, cx: &mut Context<Self>) {
        let detail_before = self.shows_detail(cx);
        let make = |view: &Self| {
            list(
                &view.facts,
                &view.ui,
                view.mode,
                Instant::now(),
                SystemTime::now(),
            )
        };
        let mut listing = make(self);
        if let Some(next) = self.next_selection(&listing.rows, cx) {
            if self.ui.selected.is_some() {
                self.moved_at = Some(Instant::now());
            }
            self.ui.selected = next;
            listing = make(self);
        }
        let mut reset_detail = false;
        if self.in_detail && !self.ui.selected.as_ref().is_some_and(RowKey::has_detail) {
            self.in_detail = false;
            self.sync_detail_place(cx);
            reset_detail = true;
        }
        let spinners_changed = self.has_spinners != listing.spins;
        self.has_spinners = listing.spins;
        self.running = listing.running;
        self.ages = listing.ages;
        self.message_ages = listing.message_ages;
        let height = self.content.read(cx).height();
        self.content
            .update(cx, |content, cx| content.apply(listing.rows, cx));
        self.show_bars(cx);
        self.show_detail(cx);
        let detail_changed = detail_before != self.shows_detail(cx);
        let resized = self.mode == Mode::Menu && height != self.content.read(cx).height();
        if reset_detail || spinners_changed || resized || detail_changed {
            cx.notify();
        }
        // Re-arm the age/uptime timer in `start_refresh` when relisted from
        // outside the refresh loop (e.g. `open_agent_activity`, filter switch,
        // or section expand) so live uptimes and ages never stay frozen.
        if !self.in_refresh_loop
            && (!self.running.is_empty() || !self.ages.is_empty() || !self.message_ages.is_empty())
        {
            let _ = self.wake_tx.try_send(());
        }
    }

    /// What to select when the selected row is gone, or none was: the row
    /// that took its place, at first the first one.
    fn next_selection(&self, rows: &[Row], cx: &App) -> Option<Option<RowKey>> {
        let there = |key: &RowKey| rows.iter().any(|r| r.key().as_ref() == Some(key));
        let selected = self.ui.selected.as_ref();
        if selected.is_some_and(there) {
            return None;
        }
        let was = selected.and_then(|key| {
            let before = &self.content.read(cx).rows;
            before.iter().position(|r| r.key().as_ref() == Some(key))
        });
        let next = selection_after(rows, was);
        (next.as_ref() != selected).then_some(next)
    }

    fn show_bars(&mut self, cx: &mut Context<Self>) {
        let workspace_filter = self.workspace_filter();
        let workspace_filter_name =
            workspace_filter.and_then(|id| self.facts.workspace_filter_name(id));
        let state = BarState {
            counts: self.facts.counts(),
            apps_running: self.facts.apps_running(),
            scope: self.ui.scope,
            workspace_filter,
            workspace_filter_name,
            repositories: self.facts.repositories,
            current_repo: self.facts.current_repo_name.clone(),
            hidden_messages: self.facts.hidden_messages(),
            show_hidden: self.ui.show_hidden,
            placement: self.placement,
            shortcut: place::activity_shortcut(cx),
        };
        ActivityBar::show(&self.header, &state, cx);
        if self.mode == Mode::Menu {
            ActivityBar::show(&self.footer, &state, cx);
        }
    }

    fn row(&self, key: &RowKey, cx: &App) -> Option<Row> {
        let rows = &self.content.read(cx).rows;
        rows.iter()
            .find(|row| row.key().as_ref() == Some(key))
            .cloned()
    }

    fn selected_row(&self, cx: &App) -> Option<Row> {
        self.row(self.ui.selected.as_ref()?, cx)
    }

    fn show_detail(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Menu {
            return;
        }
        let row = self.selected_row(cx);
        let terminal = row.as_ref().and_then(detail::terminal_of);
        let agent = terminal.and_then(|t| self.facts.agent(t)).cloned();
        let data = DetailData {
            subagents: self
                .facts
                .subagents
                .iter()
                .filter(|s| Some(s.parent) == terminal)
                .cloned()
                .collect(),
            messages: agent.as_ref().map_or_else(Vec::new, |agent| {
                self.facts
                    .messages_with(agent)
                    .filter(|m| self.ui.show_hidden || !m.hidden)
                    .take(5)
                    .cloned()
                    .collect()
            }),
            row,
            agent,
        };
        self.detail.update(cx, |detail, cx| detail.show(data, cx));
    }

    fn terminal(&self, id: EntityId, cx: &App) -> Option<Entity<TerminalView>> {
        let workbench = self.workbench.upgrade()?;
        let found = workbench
            .read(cx)
            .workspaces
            .iter()
            .flat_map(|w| w.all_surfaces())
            .filter_map(Surface::terminal)
            .find(|t| t.entity_id() == id)
            .cloned();
        found
    }

    // MARK: The list's state

    pub(crate) fn select(&mut self, key: RowKey, cx: &mut Context<Self>) {
        self.moved_at = None;
        if self.ui.selected.as_ref() != Some(&key) {
            self.ui.selected = Some(key);
            self.relist(cx);
        }
    }

    pub(crate) fn click(
        &mut self,
        key: &RowKey,
        twice: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus.is_focused(window) || !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        self.select(key.clone(), cx);
        if matches!(key, RowKey::Section(_) | RowKey::Finished(_)) {
            return self.toggle(key, cx);
        }
        if self.mode == Mode::Menu || twice {
            return self.open_row(window, cx);
        }
        if !self.is_wide() {
            self.set_in_detail(true, cx);
        } else if self.in_detail {
            self.set_in_detail(false, cx);
        }
    }

    /// Show the row of `key`, opening what hides it.
    pub(crate) fn reveal(&mut self, key: RowKey, window: &mut Window, cx: &mut Context<Self>) {
        if let RowKey::Message(_) = &key {
            self.ui.collapsed.remove(&SectionKey::Messages);
        }
        self.focus_list(window, cx);
        self.select(key, cx);
        self.scroll_to_selected(cx);
    }

    fn toggle(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        match key {
            RowKey::Section(section) => {
                if !self.ui.collapsed.remove(section) {
                    self.ui.collapsed.insert(section.clone());
                }
            }
            RowKey::Finished(terminal) => {
                if !self.ui.finished_shown.remove(terminal) {
                    self.ui.finished_shown.insert(*terminal);
                }
            }
            _ => return,
        }
        self.relist(cx);
    }

    pub(crate) fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        self.ui.scope = match self.ui.scope {
            RepoScope::All => RepoScope::Current,
            RepoScope::Current => RepoScope::All,
        };
        self.relist(cx);
    }

    /// Filter the activity feed to a single workspace (`Some(id)`) or show all
    /// workspaces (`None`). Used by the header quick-filter pills and by the
    /// sidebar Workspaces Scope Drawer.
    pub(crate) fn set_workspace_filter(
        &mut self,
        workspace_id: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.ui.workspace_filter != workspace_id {
            self.ui.workspace_filter = workspace_id;
            self.relist(cx);
            let workbench = self.workbench.clone();
            gpui_kit::App::defer(cx, move |cx| {
                let _ = workbench.update(cx, |_, cx| cx.notify());
            });
        }
    }

    pub(crate) fn workspace_filter(&self) -> Option<u64> {
        self.ui.workspace_filter
    }

    pub(crate) fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.ui.show_hidden = !self.ui.show_hidden;
        self.relist(cx);
    }

    /// Hide the finished messages listed. Agents can still read their
    /// replies: nothing is deleted.
    pub(crate) fn clear_messages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed = &self.content.read(cx).rows;
        let messages: Vec<_> = listed
            .iter()
            .filter_map(|row| match row {
                Row::Message { message, .. } if !message.hidden && is_finished(message) => {
                    Some(message.clone())
                }
                _ => None,
            })
            .collect();
        if messages.is_empty() {
            return;
        }
        if let Err(error) = self.cache.clear(&messages) {
            crate::ui::toasts::show(
                window,
                cx,
                crate::ui::toasts::Toast::new(
                    crate::ui::toasts::Kind::Warning,
                    format!("Some messages couldn't be cleared: {error}"),
                ),
            );
        }
        self.refresh_now(cx);
    }

    fn sync_detail_place(&self, cx: &mut Context<Self>) {
        if self.mode == Mode::Menu {
            return;
        }
        let (narrow, active) = (!self.is_wide(), self.in_detail);
        self.detail
            .update(cx, |detail, cx| detail.set_place(narrow, active, cx));
    }

    fn set_in_detail(&mut self, to: bool, cx: &mut Context<Self>) {
        let to = to && self.mode == Mode::Full;
        if self.in_detail != to {
            self.in_detail = to;
            self.sync_detail_place(cx);
            cx.notify();
        }
    }

    pub(crate) fn leave_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_in_detail(false, cx);
        self.focus_list(window, cx);
        self.scroll_to_selected(cx);
    }

    fn scroll_to_selected(&mut self, cx: &mut Context<Self>) {
        let selected = self.ui.selected.clone();
        self.content.update(cx, |content, cx| {
            let index = content
                .rows
                .iter()
                .position(|row| row.key().is_some() && row.key() == selected);
            let Some(index) = index else {
                return;
            };
            content.list.scroll_to_reveal_item(index);
            cx.notify();
        });
        self.scrollbar.update(cx, |_, cx| cx.notify());
    }

    // MARK: Actions

    fn with_workbench(
        &self,
        window: &mut Window,
        cx: &mut App,
        run: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        let workbench = self.workbench.clone();
        window.defer(cx, move |window, cx| {
            let _ = workbench.update(cx, |w, cx| run(w, window, cx));
        });
    }

    pub(crate) fn pin(&mut self, pin: Pin, window: &mut Window, cx: &mut Context<Self>) {
        self.with_workbench(window, cx, move |w, window, cx| {
            w.pin_agent_activity(pin, window, cx)
        });
    }

    pub(crate) fn unpin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_workbench(window, cx, |w, window, cx| {
            w.unpin_agent_activity(window, cx)
        });
    }

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = self.mode == Mode::Menu;
        self.with_workbench(window, cx, move |w, window, cx| {
            if menu {
                w.close_agents_menu(true, window, cx)
            } else {
                w.close_agent_activity(window, cx)
            }
        });
    }

    pub(crate) fn open_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_workbench(window, cx, |w, window, cx| {
            w.close_agents_menu(true, window, cx);
            w.present_agent_integration(crate::agents::integration::Part::Hooks, window, cx)
        });
    }

    pub(crate) fn open_auto_approve_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_workbench(window, cx, |w, window, cx| {
            w.open_settings(Some("agent_"), window, cx)
        });
    }

    /// From the menu to the full view, at the same row, going on with
    /// `then` there.
    pub(crate) fn expand(
        &mut self,
        then: Option<(RowKey, Act)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.ui.selected.clone();
        self.with_workbench(window, cx, move |w, window, cx| {
            let view = w.open_agent_activity(window, cx);
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| {
                    if view.dirty || agent_messages::activity_view_revision() != view.last_revision
                    {
                        view.refresh_now(cx);
                    }
                    match then {
                        Some((key, act)) => {
                            view.select(key.clone(), cx);
                            view.perform(&key, act, window, cx);
                        }
                        None => {
                            if let Some(key) = selected {
                                view.select(key, cx);
                            }
                        }
                    }
                    view.scroll_to_selected(cx);
                })
            });
        });
    }

    /// Return on the selected row, or a click in the menu.
    fn open_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        match open_decision(&row, self.mode) {
            OpenDecision::Perform(key, act) => self.perform(&key, act, window, cx),
            OpenDecision::Expand => self.expand(None, window, cx),
            OpenDecision::EnterDetail => self.set_in_detail(true, cx),
            OpenDecision::None => {}
        }
    }

    /// Do `act` with the row of `key`.
    pub(crate) fn perform(
        &mut self,
        key: &RowKey,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if act == Act::Toggle {
            return self.toggle(key, cx);
        }
        let is_menu = self.mode == Mode::Menu;
        if is_menu && act == Act::Message {
            return self.expand(Some((key.clone(), act)), window, cx);
        }
        // What stays in the list leaves the menu open.
        if is_menu
            && !matches!(
                act,
                Act::Approve | Act::Decline | Act::Land | Act::InsertHeld
            )
        {
            self.close(window, cx);
        }
        match key {
            RowKey::Request(id) => {
                let id = *id;
                self.with_workbench(window, cx, move |w, window, cx| {
                    match act {
                        Act::Approve => w.approve_agent_request(id, window, cx),
                        Act::Decline => w.decline_agent_request(id, window, cx),
                        _ => w.review_agent_request(id, window, cx),
                    };
                });
            }
            RowKey::Finish(id) => {
                let id = *id;
                self.with_workbench(window, cx, move |w, window, cx| {
                    let found = w
                        .finish_ready_items(cx)
                        .into_iter()
                        .find(|item| item.view.entity_id() == id);
                    let Some(item) = found else {
                        return;
                    };
                    if act == Act::Land {
                        w.start_finish_in_background(item.view, window, cx);
                    } else {
                        w.reveal_finish_tab(&item.view, window, cx);
                    }
                });
            }
            RowKey::Agent(id) | RowKey::Finished(id) => self.act_on_agent(*id, act, window, cx),
            RowKey::AppRunner(workspace_id, port) => {
                if act == Act::OpenUrl {
                    let url = self
                        .facts
                        .app_runner(*workspace_id, *port)
                        .map(|app| app.url())
                        .unwrap_or_else(|| format!("http://localhost:{port}"));
                    cx.open_url(&url);
                }
            }
            RowKey::Subagent(parent, id) => {
                let found = self
                    .facts
                    .subagents
                    .iter()
                    .find(|s| s.parent == *parent && s.id == *id)
                    .cloned();
                let Some(subagent) = found else {
                    return;
                };
                match act {
                    Act::OpenWorktree => {
                        let Some(folder) = subagent.worktree else {
                            return;
                        };
                        self.with_workbench(window, cx, move |w, window, cx| {
                            w.open_workspace(Path::new(&folder), window, cx)
                        });
                    }
                    Act::CopyReport => copy(subagent.result.unwrap_or_default(), cx),
                    _ => self.act_on_agent(*parent, act, window, cx),
                }
            }
            RowKey::Wait(id) => {
                let Some(wait) = self.facts.waits.iter().find(|w| w.wait_id == *id) else {
                    return;
                };
                let pane = match act {
                    Act::OpenOther => wait.target_pane.clone(),
                    _ => wait.waiter_pane.clone(),
                };
                self.go_to(pane, None, window, cx);
            }
            RowKey::Message(key) => {
                let Some(message) = self.facts.messages.iter().find(|m| m.key == *key) else {
                    return;
                };
                match act {
                    Act::CopyMessage => {
                        let text = match &message.full_reply {
                            Some(reply) => format!("{}\n\n{reply}", message.full_body),
                            None => message.full_body.clone(),
                        };
                        copy(text, cx);
                    }
                    Act::OpenOther => {
                        let (pane, folder) =
                            (message.sender_pane.clone(), message.sender_folder.clone());
                        self.go_to(pane, folder, window, cx);
                    }
                    _ => {
                        let (pane, folder) =
                            (message.target_pane.clone(), message.target_folder.clone());
                        self.go_to(pane, folder, window, cx);
                    }
                }
            }
            RowKey::Section(_) => {}
        }
    }

    fn act_on_agent(
        &mut self,
        id: EntityId,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(terminal), Some(agent)) = (self.terminal(id, cx), self.facts.agent(id).cloned())
        else {
            return;
        };
        let workspace = agent.workspace.id;
        match act {
            Act::InsertHeld => {
                terminal.update(cx, |t, cx| agent_messages::insert_held(&agent.pane, t, cx));
                agent_messages::bump_activity();
                self.refresh_now(cx);
            }
            Act::Message => self.write_to(&agent, terminal, window, cx),
            Act::ReviewTurn => self.with_workbench(window, cx, move |w, window, cx| {
                w.review_last_agent_turn(Some(terminal), window, cx)
            }),
            Act::FinishTask => self.with_workbench(window, cx, move |w, window, cx| {
                let index = w.workspaces.iter().position(|ws| ws.id == workspace);
                if index.is_some() {
                    w.open_finish_task(index, window, cx);
                }
            }),
            Act::Overlaps => self.with_workbench(window, cx, move |w, window, cx| {
                w.show_overlaps(workspace, window, cx)
            }),
            Act::Problems => self.with_workbench(window, cx, move |w, window, cx| {
                w.reveal_terminal(&terminal, window, cx);
                w.show_problems(window, cx);
            }),
            // Answer too: a question is answered where all of it shows.
            _ => self.with_workbench(window, cx, move |w, window, cx| {
                w.reveal_terminal(&terminal, window, cx)
            }),
        }
    }

    /// The terminal of `pane`, else the folder it was in.
    fn go_to(
        &self,
        pane: String,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workbench = self.workbench.clone();
        window.defer(cx, move |window, cx| {
            // Resolve before `workbench.update`: when `STORE.terminals` misses
            // (closed terminal or non-agent shell), `terminal_for_pane` reads
            // `session::workbenches(cx)` and would double-borrow `workbench`.
            let terminal = (!pane.is_empty())
                .then(|| agent_messages::terminal_for_pane(&pane, cx))
                .flatten();
            let _ = workbench.update(cx, |w, cx| {
                if let Some(terminal) = terminal {
                    return w.reveal_terminal(&terminal, window, cx);
                }
                match folder.filter(|f| !f.is_empty() && Path::new(f).is_dir()) {
                    Some(folder) => w.open_workspace(Path::new(&folder), window, cx),
                    None => w.set_notice("That terminal is closed.".into(), cx),
                }
            });
        });
    }

    // MARK: Writing to an agent

    fn write_to(
        &mut self,
        agent: &AgentEntry,
        terminal: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .writing
            .as_ref()
            .is_some_and(|w| w.terminal.entity_id() == terminal.entity_id());
        if !same {
            let theme = terminal.read(cx).theme.clone();
            let palette = self.palette.clone();
            let (pane, to) = (agent.pane.clone(), agent.place());
            let (root, trusted) = (
                agent.workspace.root.to_string_lossy().into_owned(),
                agent.workspace.trusted,
            );
            let composer = cx
                .new(|cx| AgentComposer::new(pane, to.clone(), root, trusted, theme, palette, cx));
            let subscription = cx.subscribe_in(&composer, window, Self::composer_event);
            self.writing = Some(Writing {
                terminal: terminal.downgrade(),
                to,
                composer,
                refused: false,
                _subscription: subscription,
            });
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn composer_event(
        &mut self,
        composer: &Entity<AgentComposer>,
        event: &ComposerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self.writing.as_ref().and_then(|w| w.terminal.upgrade());
        let Some(terminal) = terminal else {
            return self.stop_writing(window, cx);
        };
        match event {
            ComposerEvent::Send { text, submit } => {
                // Text and Return in a prompt that asks something could
                // accept its highlighted choice. It stays here instead.
                if terminal.read(cx).asks_something() {
                    composer.update(cx, |c, cx| c.set_text(text.clone(), cx));
                    if let Some(writing) = &mut self.writing {
                        writing.refused = true;
                    }
                    return cx.notify();
                }
                terminal.update(cx, |t, cx| {
                    if t.direct {
                        t.paste_into_program(text, *submit, cx);
                    } else {
                        // The agent is gone: never a command for the shell.
                        t.set_draft(text, cx);
                    }
                });
                if *submit {
                    self.stop_writing(window, cx);
                } else if let Some(writing) = &mut self.writing {
                    writing.refused = false;
                    cx.notify();
                }
            }
            ComposerEvent::Close => self.stop_writing(window, cx),
            ComposerEvent::Interrupt => {
                terminal.update(cx, |t, _| t.backend.write(&[0x03]));
            }
        }
    }

    fn stop_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing.take().is_some() {
            self.focus_list(window, cx);
        }
    }

    fn writing_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let writing = self.writing.as_ref()?;
        let p = &self.palette;
        // Said before anything is written, as sending will be refused.
        let asks = writing
            .terminal
            .upgrade()
            .is_some_and(|t| t.read(cx).asks_something());
        let note =
            (asks || writing.refused).then(|| {
                div()
                .id("agent-activity-not-sent")
                .role(Role::Status)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(14.))
                .py(px(7.))
                .text_size(px(11.5))
                .text_color(hsla(p.attention))
                .child(icon("circle-alert", 12., p.attention))
                .child(div().flex_1().min_w_0().child(match (asks, writing.refused) {
                    (true, true) => {
                        "Not sent: it's waiting for an answer, and Return could accept the \
                         highlighted choice. Answer it in its terminal first; the message stays \
                         here."
                    }
                    (true, false) => {
                        "It's waiting for an answer. A message can be sent once that's given."
                    }
                    _ => "Not sent yet. It has its answer now, so the message can go.",
                }))
            });
        let close = icon_button(
            "act-writing-close",
            "x",
            "Close the message",
            22.,
            12.,
            false,
            p,
        )
        .on_click(cx.listener(|view, _, window, cx| view.stop_writing(window, cx)));
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .bg(hsla(p.chrome))
                // The composer brings the line above it.
                .when(note.is_some(), |d| {
                    d.border_t_1().border_color(hsla(p.hairline_strong))
                })
                .children(note)
                .child(
                    div()
                        .flex()
                        .child(div().flex_1().min_w_0().child(writing.composer.clone()))
                        .child(
                            div()
                                .flex_none()
                                .pt(px(5.))
                                .pr(px(8.))
                                .border_t_1()
                                .border_color(hsla(p.hairline))
                                .child(close),
                        ),
                )
                .into_any_element(),
        )
    }

    // MARK: The keyboard

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Only the list's: the message box has its own.
        if !self.focus.is_focused(window) {
            return;
        }
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt || m.shift {
            return;
        }
        if self.key(event.keystroke.key.as_str(), event.is_held, window, cx) {
            cx.stop_propagation();
        }
    }

    fn key(&mut self, key: &str, held: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let in_detail = self.in_detail && self.shows_detail(cx);
        let scroll = in_detail.then_some(match key {
            "j" | "down" => (0., 1.),
            "k" | "up" => (0., -1.),
            "pagedown" => (1., 0.),
            "pageup" => (-1., 0.),
            "home" => (f32::NEG_INFINITY, 0.),
            "end" => (f32::INFINITY, 0.),
            _ => (0., 0.),
        });
        if let Some((pages, lines)) = scroll.filter(|s| *s != (0., 0.)) {
            self.detail
                .update(cx, |detail, cx| detail.scroll_by(pages, lines, cx));
            return true;
        }
        match key {
            "j" | "down" => self.move_selection(1, cx),
            "k" | "up" => self.move_selection(-1, cx),
            "pagedown" => self.move_selection(10, cx),
            "pageup" => self.move_selection(-10, cx),
            "home" => self.move_selection(isize::MIN, cx),
            "end" => self.move_selection(isize::MAX, cx),
            "right" | "l" | "space" => self.go_in(window, cx),
            "left" | "h" => self.go_out(window, cx),
            "escape" if in_detail => self.leave_detail(window, cx),
            // In a pane it isn't Escape's to close.
            "escape" if self.placement == Placement::Pinned => return false,
            "escape" => self.close(window, cx),
            _ if held => {}
            "s" if self.mode == Mode::Menu => self.toggle_scope(cx),
            "x" if self.mode == Mode::Full => self.clear_messages(window, cx),
            "z" if self.mode == Mode::Full => self.toggle_hidden(cx),
            "enter" => {
                if !self.just_moved() {
                    self.open_row(window, cx)
                }
            }
            key => {
                let Some(row) = self.selected_row(cx) else {
                    return false;
                };
                let (Some(act), Some(row_key)) = (act_for_key(&row, key), row.key()) else {
                    return false;
                };
                if !self.just_moved() {
                    self.perform(&row_key, act, window, cx);
                }
            }
        }
        true
    }

    /// The row under the keyboard changed a moment ago, not by the user.
    fn just_moved(&self) -> bool {
        self.moved_at.is_some_and(|at| at.elapsed() < SETTLE)
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = &self.content.read(cx).rows;
        let keys: Vec<RowKey> = rows.iter().filter_map(Row::key).collect();
        if keys.is_empty() {
            return;
        }
        let at = keys
            .iter()
            .position(|k| Some(k) == self.ui.selected.as_ref())
            .unwrap_or(0);
        let next = (at as isize)
            .saturating_add(by)
            .clamp(0, keys.len() as isize - 1) as usize;
        self.select(keys[next].clone(), cx);
        self.scroll_to_selected(cx);
    }

    /// → opens what's closed, then goes into the detail.
    fn go_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        let key = row.key();
        match (&row, key) {
            (
                Row::Section {
                    collapsed: true, ..
                }
                | Row::Finished {
                    expanded: false, ..
                },
                Some(key),
            ) => self.toggle(&key, cx),
            (Row::Section { .. }, _) => self.move_selection(1, cx),
            _ if self.mode == Mode::Menu => self.expand(None, window, cx),
            (_, Some(key)) if key.has_detail() => self.set_in_detail(true, cx),
            _ => {}
        }
    }

    /// ← leaves the detail, closes what's open, and goes to the heading.
    fn go_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_detail && self.shows_detail(cx) {
            return self.leave_detail(window, cx);
        }
        match self.selected_row(cx) {
            Some(
                row @ (Row::Section {
                    collapsed: false, ..
                }
                | Row::Finished { expanded: true, .. }),
            ) => {
                if let Some(key) = row.key() {
                    self.toggle(&key, cx);
                }
            }
            Some(Row::Section { .. }) | None => {}
            Some(row) => {
                let rows = &self.content.read(cx).rows;
                let at = rows.iter().position(|r| *r == row).unwrap_or(0);
                let heading = rows[..at]
                    .iter()
                    .rev()
                    .find(|r| matches!(r, Row::Section { .. }))
                    .and_then(Row::key);
                if let Some(key) = heading {
                    self.select(key, cx);
                    self.scroll_to_selected(cx);
                }
            }
        }
    }

    // MARK: Following the agents

    fn next_age_delay(&self, cx: &App) -> Option<Duration> {
        if !self.is_visible(cx) {
            return None;
        }
        next_age_tick(
            &self.running,
            &self.ages,
            &self.message_ages,
            Instant::now(),
            SystemTime::now(),
        )
    }

    fn start_refresh(&mut self, wake_rx: async_channel::Receiver<()>, cx: &mut Context<Self>) {
        let activity_rx = agent_messages::subscribe_activity();
        self._refresh = Some(cx.spawn(async move |this, cx| loop {
            let next_age = this
                .read_with(cx, |view, cx| view.next_age_delay(cx))
                .ok()
                .flatten();
            enum Wake {
                Activity,
                Immediate,
                AgeTick,
                Closed,
            }
            let wake = match next_age {
                Some(delay) => {
                    futures::select_biased! {
                        res = wake_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Immediate,
                            Err(_) => Wake::Closed,
                        },
                        res = activity_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Activity,
                            Err(_) => Wake::Closed,
                        },
                        _ = cx.background_executor().timer(delay).fuse() => Wake::AgeTick,
                    }
                }
                None => {
                    futures::select_biased! {
                        res = wake_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Immediate,
                            Err(_) => Wake::Closed,
                        },
                        res = activity_rx.recv().fuse() => match res {
                            Ok(()) => Wake::Activity,
                            Err(_) => Wake::Closed,
                        },
                    }
                }
            };
            let immediate = matches!(wake, Wake::Immediate);
            let age_tick = matches!(wake, Wake::AgeTick);
            match wake {
                Wake::Closed => break,
                Wake::Activity => {
                    cx.background_executor().timer(COALESCE_WINDOW).await;
                    while activity_rx.try_recv().is_ok() {}
                }
                Wake::Immediate => {
                    while wake_rx.try_recv().is_ok() {}
                    while activity_rx.try_recv().is_ok() {}
                }
                Wake::AgeTick => {}
            }
            let keep_going = this.update(cx, |view, cx| {
                if view.is_visible(cx) {
                    let up_to_date = !view.dirty
                        && view.was_visible
                        && agent_messages::activity_view_revision() == view.last_revision;
                    view.was_visible = true;
                    view.in_refresh_loop = true;
                    if age_tick && up_to_date {
                        // Facts haven't changed: update formatted ages/uptimes
                        // without re-running `snapshot::read()` fs syscalls.
                        view.relist(cx);
                    } else if !(immediate && up_to_date) {
                        view.refresh_now(cx);
                    }
                    view.in_refresh_loop = false;
                } else {
                    view.was_visible = false;
                    view.dirty = true;
                }
            });
            if keep_going.is_err() {
                break;
            }
        }));
    }

    fn ensure_spinner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.spinner.is_some() || !self.should_spin(window) {
            return;
        }
        self.spinner = Some(cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(crate::agents::views::next_spinner_step_delay())
                .await;
            let keep = this.update_in(cx, |view, window, cx| {
                let spinning = view.should_spin(window) && view.is_visible(cx);
                if spinning {
                    view.rings.update(cx, |_, cx| cx.notify());
                } else {
                    view.spinner = None;
                    if !view.is_visible(cx) {
                        view.was_visible = false;
                    }
                }
                spinning
            });
            if !matches!(keep, Ok(true)) {
                break;
            }
        }));
    }

    /// The theme's colors, set on this view, for the ones inside it.
    fn pass_palette(&mut self, cx: &mut Context<Self>) {
        if self.content.read(cx).palette == self.palette {
            return;
        }
        let p = self.palette.clone();
        self.content.update(cx, |v, _| v.palette = p.clone());
        self.header.update(cx, |v, _| v.palette = p.clone());
        self.footer.update(cx, |v, _| v.palette = p.clone());
        self.detail.update(cx, |v, _| v.palette = p.clone());
        if let (Some(writing), Some(workbench)) = (&self.writing, self.workbench.upgrade()) {
            let theme = workbench.read(cx).theme.clone();
            writing
                .composer
                .update(cx, |c, cx| c.set_theme(theme, p, cx));
        }
        // A notify while drawing is lost.
        let (content, header, footer, detail) = (
            self.content.clone(),
            self.header.clone(),
            self.footer.clone(),
            self.detail.clone(),
        );
        App::defer(cx, move |cx| {
            content.update(cx, |_, cx| cx.notify());
            header.update(cx, |_, cx| cx.notify());
            footer.update(cx, |_, cx| cx.notify());
            detail.update(cx, |_, cx| cx.notify());
        });
    }

    /// The list with its rings and scrollbar over it.
    fn list_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        // Dragging the scrollbar scrolls the list without a notify: drawn
        // for each of those frames, and once more, kept, when it's over.
        let dragging = self.scroll_dragging.get();
        let content = if self.scroll_dirty.take() || dragging {
            if !dragging {
                let content = self.content.clone();
                App::defer(cx, move |cx| content.update(cx, |_, cx| cx.notify()));
            }
            div()
                .size_full()
                .child(self.content.clone())
                .into_any_element()
        } else {
            kept(
                &self.content,
                StyleRefinement::default().size_full(),
                window,
                cx,
            )
        };
        div()
            .relative()
            .h_full()
            .min_w_0()
            .child(content)
            .child(self.scrollbar.clone())
            .child(self.rings.clone())
    }

    /// The detail with its scrollbar over it, kept as drawn except while
    /// dragging the scrollbar thumb.
    fn detail_pane(
        &mut self,
        wide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let dragging = self.detail_scroll_dragging.get();
        let detail = if self.detail_scroll_dirty.take() || dragging {
            if !dragging {
                let detail = self.detail.clone();
                App::defer(cx, move |cx| detail.update(cx, |_, cx| cx.notify()));
            }
            div()
                .size_full()
                .child(self.detail.clone())
                .into_any_element()
        } else {
            kept(
                &self.detail,
                StyleRefinement::default().size_full(),
                window,
                cx,
            )
        };
        div()
            .relative()
            .h_full()
            .when(wide, |d| {
                d.w(px(320.))
                    .flex_none()
                    .border_l_1()
                    .border_color(hsla(if self.in_detail {
                        self.palette.accent.opacity(0.6)
                    } else {
                        self.palette.hairline
                    }))
            })
            .when(!wide, |d| d.flex_1().min_w_0())
            .child(detail)
            .child(self.detail_scrollbar.clone())
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_state(&self, window: &Window, cx: &App) -> serde_json::Value {
        let rows: Vec<serde_json::Value> = self
            .content
            .read(cx)
            .rows
            .iter()
            .filter(|row| row.key().is_some())
            .map(|row| {
                serde_json::json!({
                    "says": row.spoken(),
                    "needsYou": row.needs_you(),
                    "selected": row.key() == self.ui.selected,
                    "actions": row.actions().iter().map(|a| a.label.to_string()).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "placement": format!("{:?}", self.placement).to_lowercase(),
            "counts": self.facts.counts().summary(),
            "appsRunning": self.facts.apps_running(),
            "workspaceFilter": self.ui.workspace_filter,
            "rows": rows,
            "detail": self.shows_detail(cx),
            "inDetail": self.in_detail,
            "wide": self.is_wide(),
            "focused": self.focus.is_focused(window),
            "shown": self.detail.read(cx).debug_state(),
            "writing": self.writing.as_ref().map(|w| w.to.clone()),
            "refused": self.writing.as_ref().is_some_and(|w| w.refused),
            "hiddenMessages": self.facts.hidden_messages(),
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_says(&self, text: &str, cx: &App) -> bool {
        let rows = &self.content.read(cx).rows;
        rows.iter().any(|row| row.spoken().contains(text))
    }

    /// Select the first row whose spoken text has `text`.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_select(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let rows = &self.content.read(cx).rows;
        let key = rows
            .iter()
            .find(|row| row.spoken().contains(text))
            .and_then(Row::key);
        let found = key.is_some();
        if let Some(key) = key {
            self.select(key, cx);
            self.scroll_to_selected(cx);
        }
        found
    }
}

/// What pressing Return (or clicking in the Agents menu) does on `row`.
#[derive(Debug, PartialEq, Eq)]
enum OpenDecision {
    Perform(RowKey, Act),
    Expand,
    EnterDetail,
    None,
}

fn open_decision(row: &Row, mode: Mode) -> OpenDecision {
    match (row.key(), act_for_key(row, "enter")) {
        (Some(key), Some(act)) => OpenDecision::Perform(key, act),
        (Some(key), None) if mode == Mode::Menu => match row.actions().first() {
            Some(first) => OpenDecision::Perform(key, first.act),
            None => OpenDecision::Expand,
        },
        (None, None) if mode == Mode::Menu => OpenDecision::Expand,
        (Some(key), None) if key.has_detail() => OpenDecision::EnterDetail,
        _ => OpenDecision::None,
    }
}

/// The row to select in `rows` when the one at `was` is gone, or at first.
fn selection_after(rows: &[Row], was: Option<usize>) -> Option<RowKey> {
    let row = |row: &Row| {
        (!matches!(row, Row::Section { .. }))
            .then(|| row.key())
            .flatten()
    };
    if was.is_none() {
        // On initial open, prefer an actionable agent/request/finish row over
        // an App Runner card so the inspector starts on agent context.
        let primary_item = |r: &Row| {
            (!matches!(r, Row::Section { .. } | Row::AppRunner { .. }))
                .then(|| r.key())
                .flatten()
        };
        if let Some(key) = rows.iter().find_map(primary_item) {
            return Some(key);
        }
    }
    let from = was.unwrap_or(0).min(rows.len());
    rows[from..]
        .iter()
        .find_map(row)
        .or_else(|| rows[..from].iter().rev().find_map(row))
        .or_else(|| rows.iter().find_map(Row::key))
}

fn copy(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

impl Render for AgentActivityView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.pass_palette(cx);
        // Hidden until now, or something changed: read outside the frame.
        if !self.was_visible
            || self.dirty
            || agent_messages::activity_view_revision() != self.last_revision
        {
            self.was_visible = true;
            self.dirty = true;
            let _ = self.wake_tx.try_send(());
        }
        self.ensure_spinner(window, cx);

        let full = || StyleRefinement::default().size_full();
        let wide = self.is_wide();
        let detail_shown = self.shows_detail(cx);
        let list = (!detail_shown || wide).then(|| self.list_pane(window, cx));
        let detail = detail_shown.then(|| self.detail_pane(wide, window, cx));
        let p = self.palette.clone();
        let body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(list.map(|list| list.flex_1().min_w_0()))
            .children(detail);

        // Its size, known only once it's laid out: across the threshold it
        // is drawn again and the detail's placement updates outside draw.
        let measure = {
            let (width, bottom) = (self.width.clone(), self.header_bottom.clone());
            let view = cx.weak_entity();
            canvas(
                move |bounds, window, cx| {
                    let now = f32::from(bounds.size.width);
                    let before = width.replace(now);
                    bottom.set(f32::from(bounds.origin.y) + HEADER_HEIGHT);
                    if (before >= WIDE) != (now >= WIDE) {
                        window.defer(cx, move |_, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.sync_detail_place(cx);
                                cx.notify();
                            });
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        let is_menu = self.mode == Mode::Menu;
        div()
            .id("agent-activity-view")
            .role(Role::Region)
            .aria_label(if is_menu { "Agents" } else { "Agent Activity" })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(hsla(if is_menu { p.raised } else { p.content }))
            .child(measure)
            .child(div().flex_none().w_full().h(px(HEADER_HEIGHT)).child(kept(
                &self.header,
                full(),
                window,
                cx,
            )))
            .child(body)
            .children(self.writing_bar(cx))
            .when(is_menu, |d| {
                d.child(div().flex_none().w_full().h(px(FOOTER_HEIGHT)).child(kept(
                    &self.footer,
                    full(),
                    window,
                    cx,
                )))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(id: u64) -> Row {
        Row::Wait {
            wait: agent_messages::ActivityWait {
                wait_id: id,
                waiter_pane: String::new(),
                waiter_label: String::new(),
                target_pane: String::new(),
                target_label: String::new(),
            },
            terminal: None,
            alone: true,
            indent: 0,
            selected: false,
        }
    }

    fn heading() -> Row {
        Row::Section {
            key: SectionKey::NeedsYou,
            title: "Needs You".into(),
            count: 1,
            collapsed: false,
            clearable: false,
            selected: false,
        }
    }

    #[test]
    fn the_selection_goes_to_what_took_the_rows_place() {
        let rows = [heading(), wait(1), wait(2), Row::End];
        assert_eq!(selection_after(&rows, None), Some(RowKey::Wait(1)));
        assert_eq!(selection_after(&rows, Some(2)), Some(RowKey::Wait(2)));
        // The last one went: the one before it.
        assert_eq!(selection_after(&rows, Some(3)), Some(RowKey::Wait(2)));
        assert_eq!(selection_after(&rows, Some(9)), Some(RowKey::Wait(2)));
        // Everything is collapsed: the heading.
        assert_eq!(
            selection_after(&[heading(), Row::End], Some(1)),
            Some(RowKey::Section(SectionKey::NeedsYou))
        );
        assert_eq!(selection_after(&[Row::Empty], None), None);
    }

    #[test]
    fn open_decision_never_enters_detail_in_menu_mode() {
        // Standalone wait has no "enter" action, only `OpenOther` ("g").
        let standalone = wait(7);
        assert_eq!(
            open_decision(&standalone, Mode::Menu),
            OpenDecision::Perform(RowKey::Wait(7), Act::OpenOther)
        );
        assert_eq!(
            open_decision(&standalone, Mode::Full),
            OpenDecision::EnterDetail
        );
        // Empty row in Menu expands rather than entering detail.
        assert_eq!(open_decision(&Row::Empty, Mode::Menu), OpenDecision::Expand);
        assert_eq!(open_decision(&Row::Empty, Mode::Full), OpenDecision::None);
    }
}
