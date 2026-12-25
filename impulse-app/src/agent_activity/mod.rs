//! Live Inter-Agent Activity "Mission Control" tab (`Surface::AgentActivity`):
//! displays urgent items needing user input (`PendingRequest`, `FinishReady`,
//! `AgentState::NeedsInput`, held `WaitingOnDraft` messages), hierarchical
//! multi-repository fleet topology (`Repository → Coordinator → Child Tasks`),
//! active `WaitGraph` edges, running & finished subagents (with inline report
//! inspection and worktree launch), and live + hydrated (`SavedReply`)
//! inter-agent messages.
//!
//! GPU & cache design:
//! - `ActivityRow` variants contain ZERO positional `idx: usize` fields so
//!   prepending new messages or subagents leaves historical rows equal under
//!   `PartialEq` and preserves their measured heights in `ListState`.
//! - `diff_hunks` applies multi-hunk `ListState::splice` calls back-to-front so
//!   distant relative-age rollovers never unmeasure unchanged rows in between.
//! - Finished subagents display frozen run durations (`"Ran 12s"`) and never
//!   schedule 1 Hz timer ticks.
//! - `ActivityCache` reuses `ActivitySnapshot` (`Mailbox` messages + waits)
//!   across 20 Hz `SUBAGENT_ACTIVITY_REV` tool updates.
//! - `ActivityContent` is wrapped in `kept(&self.content)` while BOTH the
//!   75 ms working spinner (`ActivityRings`) and the 60–144 FPS fading
//!   scrollbar (`ActivityScrollbar`) render in lightweight sibling overlay
//!   entities so neither animation ever busts `ActivityContent`'s GPU cache!

mod model;
mod render;
mod snapshot;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use futures::FutureExt as _;
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollbarHandle};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Bounds, ContentMask, Context, Entity, EntityId,
    FocusHandle, FontWeight, KeyDownEvent, ListState, Pixels, Point, ScrollHandle, Size,
    StyleRefinement, Subscription, Task, WeakEntity, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette, Rgba as KitRgba};
use impulse_kit::git::task_overlap::Pair;
use impulse_kit::git::task_registry;

use self::model::{next_age_tick, ActivityFilter, ActivityRow, RowKey};
use self::render::{ActivityContent, HEADER_HEIGHT};
use self::snapshot::{build_snapshot_state, ActivityCache, ViewUiState};
use crate::agent_composer::{AgentComposer, ComposerEvent};
use crate::agent_messages;
use crate::tasks;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::parts::kept;
use crate::workbench_chrome::{chrome_button, hsla, icon, paint_ring_in, ButtonKind};
use crate::workspace::Surface;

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
                let turn = crate::agent_views::ring_turn();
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

/// Lightweight sibling overlay entity hosting `.vertical_scrollbar` outside
/// `kept(&self.content)`.
pub(crate) struct ActivityScrollbar {
    handle: SharedListScroll,
}

impl Render for ActivityScrollbar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Plain `div()` (no `.id(...)`) so no hitbox covers the list cards beneath;
        // only `Scrollbar` itself registers a hitbox on the narrow track edge.
        div()
            .absolute()
            .top(px(HEADER_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .vertical_scrollbar(&self.handle)
    }
}

/// Inline docked composer session for steering any live agent directly from
/// Mission Control without yanking focus to its terminal tab.
struct SteerSession {
    terminal: WeakEntity<TerminalView>,
    terminal_id: EntityId,
    target_label: String,
    composer: Entity<AgentComposer>,
    focus_pending: bool,
    _subscription: Subscription,
}

pub struct AgentActivityView {
    pub(crate) palette: ChromePalette,
    pub(crate) focus: FocusHandle,
    workbench: WeakEntity<Workbench>,
    view_id: EntityId,
    content: Entity<ActivityContent>,
    scrollbar: Entity<ActivityScrollbar>,
    rings: Entity<ActivityRings>,
    scroll_dirty: Rc<Cell<bool>>,
    scroll_dragging: Rc<Cell<bool>>,
    cache: ActivityCache,
    ui: ViewUiState,
    actionable: Vec<(usize, RowKey)>,
    steer: Option<SteerSession>,
    last_revision: (u64, u64),
    has_spinners: bool,
    running_subagent_instants: Vec<Instant>,
    bucketed_instants: Vec<Instant>,
    bucketed_systems: Vec<SystemTime>,
    dirty: bool,
    was_visible: bool,
    wake_tx: async_channel::Sender<()>,
    _refresh: Option<Task<()>>,
    spinner: Option<Task<()>>,
}

impl AgentActivityView {
    pub fn new(
        palette: ChromePalette,
        workbench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        let rings_buf: Rings = Default::default();
        let list = ActivityContent::new_list_state();
        let scroll_dirty = Rc::new(Cell::new(false));
        let scroll_dragging = Rc::new(Cell::new(false));

        let shared_scroll = SharedListScroll {
            list: list.clone(),
            scroll_dirty: scroll_dirty.clone(),
            dragging: scroll_dragging.clone(),
        };
        let scrollbar = cx.new(|_| ActivityScrollbar {
            handle: shared_scroll,
        });

        // Two-way sync (1/2): wheel scrolling inside `List` wakes the sibling
        // `ActivityScrollbar` during input dispatch (`DrawPhase::None`).
        {
            let sb_weak = scrollbar.downgrade();
            list.set_scroll_handler(move |_, _, cx| {
                let _ = sb_weak.update(cx, |_, cx| cx.notify());
            });
        }

        let host_weak = cx.weak_entity();
        let sb_weak = scrollbar.downgrade();
        let content = cx.new(|_| {
            ActivityContent::new(
                palette.clone(),
                workbench.clone(),
                host_weak,
                sb_weak,
                list,
                rings_buf.clone(),
            )
        });
        let rings = cx.new(|_| ActivityRings { rings: rings_buf });
        let (wake_tx, wake_rx) = async_channel::bounded(1);

        let mut view = Self {
            palette,
            focus: cx.focus_handle(),
            workbench,
            view_id: cx.entity_id(),
            content,
            scrollbar,
            rings,
            scroll_dirty,
            scroll_dragging,
            cache: ActivityCache::default(),
            ui: ViewUiState::default(),
            actionable: Vec::new(),
            steer: None,
            last_revision: (0, 0),
            has_spinners: false,
            running_subagent_instants: Vec::new(),
            bucketed_instants: Vec::new(),
            bucketed_systems: Vec::new(),
            dirty: true,
            was_visible: true,
            wake_tx,
            _refresh: None,
            spinner: None,
        };
        view.start_refresh(wake_rx, cx);
        // Populate the initial snapshot right after `show_agent_activity`
        // releases its mutable borrow of `Workbench`, before the first frame.
        let this = cx.entity();
        gpui_kit::App::defer(cx, move |cx| {
            this.update(cx, |view, cx| {
                view.refresh_now(cx);
                let _ = view.wake_tx.try_send(());
            });
        });
        view
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(steer) = &self.steer {
            let handle = steer
                .composer
                .read(cx)
                .editor
                .read(cx)
                .focus_handle()
                .clone();
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Whether this Agent Activity view is currently visible in the active tab
    /// (including as one pane of a split, unless another pane is zoomed).
    fn is_visible(&self, cx: &App) -> bool {
        let Some(workbench) = self.workbench.upgrade() else {
            return false;
        };
        let workbench = workbench.read(cx);
        let Some(tab) = workbench.workspace().active_tab() else {
            return false;
        };
        let is_me = |surface: &Surface| matches!(surface, Surface::AgentActivity(v) if v.entity_id() == self.view_id);
        if let Some(zoomed) = tab.zoomed {
            tab.panes.get(&zoomed).is_some_and(is_me)
        } else {
            tab.panes.values().any(is_me)
        }
    }

    fn should_spin(&self, window: &Window) -> bool {
        self.has_spinners && window.is_window_active() && !crate::display_options::reduce_motion()
    }

    /// Rebuild the cached snapshot and splice only changed hunks into the
    /// virtualized list. Runs outside `render()` so reading terminals never
    /// registers them in GPUI's `accessed_entities`.
    pub(crate) fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.dirty = false;
        self.was_visible = true;
        self.ui.steering_terminal = self.steer.as_ref().map(|s| s.terminal_id);

        let mut state = build_snapshot_state(&self.workbench, &mut self.cache, &self.ui, cx);

        // If the previously selected row vanished (e.g. request approved), clamp
        // selection to the nearest surviving actionable row.
        if let Some(sel) = &self.ui.selected {
            if !state.actionable.iter().any(|(_, k)| k == sel) {
                self.ui.selected = state.actionable.first().map(|(_, k)| k.clone());
                state = build_snapshot_state(&self.workbench, &mut self.cache, &self.ui, cx);
            }
        }

        let spinners_changed = self.has_spinners != state.has_spinners;
        self.last_revision = state.revision;
        self.has_spinners = state.has_spinners;
        self.running_subagent_instants = state.running_subagent_instants;
        self.bucketed_instants = state.bucketed_instants;
        self.bucketed_systems = state.bucketed_systems;
        self.actionable = state.actionable;

        let filter = self.ui.filter;
        let repo_scope = self.ui.repo_scope;
        self.content.update(cx, |content, cx| {
            content.apply_update(state.counts, filter, repo_scope, state.rows, cx);
        });
        if spinners_changed {
            cx.notify();
        }
    }

    // MARK: Interactive header, card,steer & dialog actions

    pub(crate) fn click_filter(&mut self, target: ActivityFilter, cx: &mut Context<Self>) {
        let next = self.ui.filter.toggle(target);
        if self.ui.filter != next {
            self.ui.filter = next;
            self.refresh_now(cx);
        }
    }

    pub(crate) fn toggle_repo_scope(&mut self, cx: &mut Context<Self>) {
        self.ui.repo_scope = self.ui.repo_scope.toggle();
        self.refresh_now(cx);
    }

    pub(crate) fn toggle_section(&mut self, section: model::SectionKind, cx: &mut Context<Self>) {
        if !self.ui.collapsed_sections.remove(&section) {
            self.ui.collapsed_sections.insert(section);
        }
        self.refresh_now(cx);
    }

    pub(crate) fn toggle_message_expand(&mut self, key: String, cx: &mut Context<Self>) {
        self.ui.selected = Some(RowKey::Message(key.clone()));
        if !self.ui.expanded_messages.remove(&key) {
            self.ui.expanded_messages.insert(key);
        }
        self.refresh_now(cx);
    }

    pub(crate) fn toggle_subagent_expand(
        &mut self,
        key: (EntityId, String),
        cx: &mut Context<Self>,
    ) {
        self.ui.selected = Some(RowKey::Subagent(key.0, key.1.clone()));
        if !self.ui.expanded_subagents.remove(&key) {
            self.ui.expanded_subagents.insert(key);
        }
        self.refresh_now(cx);
    }

    pub(crate) fn select_row(&mut self, key: RowKey, cx: &mut Context<Self>) {
        if self.ui.selected.as_ref() != Some(&key) {
            self.ui.selected = Some(key);
            self.refresh_now(cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn toggle_steer(
        &mut self,
        terminal: WeakEntity<TerminalView>,
        pane_id: String,
        target_label: String,
        root: String,
        trusted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(term_entity) = terminal.upgrade() else {
            return;
        };
        let term_id = term_entity.entity_id();
        if self
            .steer
            .as_ref()
            .is_some_and(|s| s.terminal_id == term_id)
        {
            self.close_steer(window, cx);
            return;
        }

        let theme = term_entity.read(cx).theme.clone();
        let palette = self.palette.clone();
        let composer = cx.new(|cx| {
            AgentComposer::new(
                pane_id,
                target_label.clone(),
                root,
                trusted,
                theme,
                palette,
                cx,
            )
        });
        let term_for_sub = terminal.clone();
        let subscription = cx.subscribe_in(
            &composer,
            window,
            move |view, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::Send { text, submit } => {
                    if let Some(t) = term_for_sub.upgrade() {
                        let direct = t.read(cx).direct;
                        if direct {
                            t.update(cx, |tv, cx| tv.paste_into_program(text, *submit, cx));
                        } else {
                            // Never execute a natural-language prompt as a shell
                            // command if the agent exited back to the shell prompt.
                            t.update(cx, |tv, cx| tv.set_draft(text, cx));
                        }
                    }
                    if *submit {
                        view.close_steer(window, cx);
                    }
                }
                ComposerEvent::Close => view.close_steer(window, cx),
                ComposerEvent::Interrupt => {
                    if let Some(t) = term_for_sub.upgrade() {
                        t.update(cx, |tv, _| tv.backend.write(&[0x03]));
                    }
                }
            },
        );

        self.steer = Some(SteerSession {
            terminal,
            terminal_id: term_id,
            target_label,
            composer,
            focus_pending: true,
            _subscription: subscription,
        });
        self.refresh_now(cx);
        cx.notify();
    }

    fn close_steer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.steer.take().is_some() {
            window.focus(&self.focus, cx);
            self.refresh_now(cx);
            cx.notify();
        }
    }

    pub(crate) fn open_overlaps_dialog(
        &mut self,
        workspace_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(wb_entity) = self.workbench.upgrade() else {
            return;
        };
        let (palette, path, main, pairs) = {
            let wb = wb_entity.read(cx);
            let Some(ws) = wb.workspaces.iter().find(|w| w.id == workspace_id) else {
                return;
            };
            if ws.task.overlaps.is_empty() {
                return;
            }
            let path = task_registry::canonical(&ws.root.to_string_lossy());
            let main = task_registry::canonical(&tasks::main_checkout_root(&path));
            (wb.palette.clone(), path, main, ws.task.overlaps.clone())
        };
        let workbench = self.workbench.clone();
        let dialog_view = cx.new(|_| ActivityOverlapDialog {
            palette,
            workbench,
            workspace_id,
            path,
            main,
            pairs,
            conflicts: HashMap::new(),
            scroll: ScrollHandle::new(),
        });
        crate::overlays::open_dialog(window, cx, move |dialog, _, _| {
            dialog
                .w(px(420.))
                .title("Changed in more than one workspace")
                .child(dialog_view.clone())
        });
    }

    // MARK: First-class keyboard navigation (`on_key_down`)

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Never intercept keystrokes while the docked `AgentComposer` editor
        // (or a modal dialog) owns focus!
        if !self.focus.is_focused(window) {
            return;
        }
        let mods = &event.keystroke.modifiers;
        if mods.platform || mods.control || mods.alt {
            return;
        }
        let key = event.keystroke.key.as_str();

        if let Some(target_filter) = ActivityFilter::from_key(key) {
            cx.stop_propagation();
            self.click_filter(target_filter, cx);
            return;
        }

        match key {
            "escape" => {
                cx.stop_propagation();
                if self.ui.filter != ActivityFilter::All
                    || self.ui.repo_scope != model::RepoScope::AllWorkspaces
                {
                    self.ui.filter = ActivityFilter::All;
                    self.ui.repo_scope = model::RepoScope::AllWorkspaces;
                    self.refresh_now(cx);
                } else if self.ui.selected.take().is_some() {
                    self.refresh_now(cx);
                }
            }
            "j" | "down" => {
                cx.stop_propagation();
                self.move_selection(1, cx);
            }
            "k" | "up" => {
                cx.stop_propagation();
                self.move_selection(-1, cx);
            }
            "enter" | "space" => {
                cx.stop_propagation();
                self.activate_selected(key == "space", window, cx);
            }
            "a" => {
                cx.stop_propagation();
                self.approve_selected(window, cx);
            }
            "d" => {
                cx.stop_propagation();
                self.decline_selected(window, cx);
            }
            "r" => {
                cx.stop_propagation();
                self.review_selected(window, cx);
            }
            "c" | "m" => {
                cx.stop_propagation();
                self.steer_selected(window, cx);
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.actionable.is_empty() {
            return;
        }
        let next_pos = match &self.ui.selected {
            Some(cur) => match self.actionable.iter().position(|(_, k)| k == cur) {
                Some(pos) => {
                    (pos as isize + delta).clamp(0, self.actionable.len() as isize - 1) as usize
                }
                None => 0,
            },
            None => {
                if delta >= 0 {
                    0
                } else {
                    self.actionable.len() - 1
                }
            }
        };
        let next_key = self.actionable[next_pos].1.clone();
        self.ui.selected = Some(next_key.clone());
        self.refresh_now(cx);
        if let Some((row_ix, _)) = self.actionable.iter().find(|(_, k)| *k == next_key) {
            let row_ix = *row_ix;
            self.content.update(cx, |content, cx| {
                content.list.scroll_to_reveal_item(row_ix);
                let _ = content.scrollbar.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        }
    }

    fn defer_workbench(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) {
        let wb = self.workbench.clone();
        window.defer(cx, move |window, cx| {
            let _ = wb.update(cx, |w, cx| f(w, window, cx));
        });
    }

    fn selected_row(&self, cx: &App) -> Option<ActivityRow> {
        let sel = self.ui.selected.as_ref()?;
        let (ix, _) = self.actionable.iter().find(|(_, k)| k == sel)?;
        self.content.read(cx).rows.get(*ix).cloned()
    }

    fn activate_selected(&mut self, space_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        match row {
            ActivityRow::Message { msg, .. } => {
                self.toggle_message_expand(msg.key, cx);
            }
            ActivityRow::Subagent { entry, .. } => {
                let has_report = entry.result.as_ref().is_some_and(|r| !r.trim().is_empty());
                if has_report {
                    self.toggle_subagent_expand((entry.parent_id, entry.subagent_id), cx);
                } else if !space_only {
                    if let Some(t) = entry.parent_terminal.upgrade() {
                        self.defer_workbench(window, cx, move |w, window, cx| {
                            w.reveal_terminal(&t, window, cx);
                        });
                    }
                }
            }
            ActivityRow::FleetAgent { entry, .. } => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_terminal(&t, window, cx);
                    });
                }
            }
            ActivityRow::NeedsInput { entry, .. } => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_terminal(&t, window, cx);
                    });
                }
            }
            ActivityRow::HeldDraft { entry, .. } => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_terminal(&t, window, cx);
                    });
                }
            }
            ActivityRow::Wait { wait, .. } => {
                if let Some(t) = agent_messages::terminal_for_pane(&wait.waiter_pane, cx) {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_terminal(&t, window, cx);
                    });
                }
            }
            ActivityRow::PendingRequest { req, .. } => {
                let req_id = req.id;
                self.defer_workbench(window, cx, move |w, window, cx| {
                    w.review_agent_request(req_id, window, cx);
                });
            }
            ActivityRow::PendingFinish { finish, .. } => {
                if let Some(v) = finish.view.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_finish_tab(&v, window, cx);
                    });
                }
            }
            _ => {}
        }
    }

    fn approve_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        match row {
            ActivityRow::PendingRequest { req, .. } if req.approve_label.is_some() => {
                let req_id = req.id;
                self.defer_workbench(window, cx, move |w, window, cx| {
                    w.approve_agent_request(req_id, window, cx);
                });
            }
            ActivityRow::PendingFinish { finish, .. } => {
                if let Some(v) = finish.view.upgrade() {
                    let one_click = finish.one_click_label.is_some();
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        if one_click {
                            w.start_finish_in_background(v, window, cx);
                        } else {
                            w.reveal_finish_tab(&v, window, cx);
                        }
                    });
                }
            }
            ActivityRow::HeldDraft { entry, .. } => {
                if let Some(t) = entry.terminal.upgrade() {
                    let pid = entry.pane_id;
                    t.update(cx, |tv, cx| agent_messages::insert_held(&pid, tv, cx));
                    agent_messages::bump_activity();
                    self.refresh_now(cx);
                }
            }
            ActivityRow::NeedsInput { entry, .. } => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_terminal(&t, window, cx);
                    });
                }
            }
            _ => {}
        }
    }

    fn decline_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActivityRow::PendingRequest { req, .. }) = self.selected_row(cx) else {
            return;
        };
        let req_id = req.id;
        self.defer_workbench(window, cx, move |w, window, cx| {
            w.decline_agent_request(req_id, window, cx);
        });
    }

    fn review_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        match row {
            ActivityRow::PendingRequest { req, .. } => {
                let req_id = req.id;
                self.defer_workbench(window, cx, move |w, window, cx| {
                    w.review_agent_request(req_id, window, cx);
                });
            }
            ActivityRow::PendingFinish { finish, .. } => {
                if let Some(v) = finish.view.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.reveal_finish_tab(&v, window, cx);
                    });
                }
            }
            ActivityRow::FleetAgent { entry, .. } if entry.turn_count > 0 => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.review_last_agent_turn(Some(t), window, cx);
                    });
                }
            }
            ActivityRow::NeedsInput { entry, .. } if entry.turn_count > 0 => {
                if let Some(t) = entry.terminal.upgrade() {
                    self.defer_workbench(window, cx, move |w, window, cx| {
                        w.review_last_agent_turn(Some(t), window, cx);
                    });
                }
            }
            _ => {}
        }
    }

    fn steer_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        match row {
            ActivityRow::FleetAgent { entry, .. } => {
                let target = format!("{} ({})", entry.agent_name, entry.workspace_name);
                let root = entry.workspace_root.to_string_lossy().into_owned();
                self.toggle_steer(
                    entry.terminal,
                    entry.pane_id,
                    target,
                    root,
                    entry.trusted,
                    window,
                    cx,
                );
            }
            ActivityRow::NeedsInput { entry, .. } => {
                let target = format!("{} ({})", entry.agent_name, entry.workspace_name);
                let root = entry.workspace_root.to_string_lossy().into_owned();
                self.toggle_steer(
                    entry.terminal,
                    entry.pane_id,
                    target,
                    root,
                    entry.trusted,
                    window,
                    cx,
                );
            }
            ActivityRow::HeldDraft { entry, .. } => {
                let target = format!("{} ({})", entry.agent_name, entry.workspace_name);
                let root = entry.workspace_root.to_string_lossy().into_owned();
                self.toggle_steer(
                    entry.terminal,
                    entry.pane_id,
                    target,
                    root,
                    entry.trusted,
                    window,
                    cx,
                );
            }
            ActivityRow::Subagent { entry, .. } => {
                let target = format!("{} ({})", entry.parent_agent, entry.workspace_name);
                let root = entry.parent_workspace_root.to_string_lossy().into_owned();
                self.toggle_steer(
                    entry.parent_terminal,
                    entry.parent_pane_id,
                    target,
                    root,
                    entry.parent_trusted,
                    window,
                    cx,
                );
            }
            _ => {}
        }
    }

    // MARK: Background push + adaptive timer loops

    fn next_age_delay(&self, cx: &App) -> Option<Duration> {
        if !self.is_visible(cx) {
            return None;
        }
        next_age_tick(
            &self.running_subagent_instants,
            &self.bucketed_instants,
            &self.bucketed_systems,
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
                    let already_fresh = immediate
                        && !view.dirty
                        && view.was_visible
                        && agent_messages::activity_view_revision() == view.last_revision;
                    view.was_visible = true;
                    if !already_fresh {
                        view.refresh_now(cx);
                    }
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
                .timer(crate::agent_views::next_spinner_step_delay())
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

    fn render_steer_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let steer = self.steer.as_mut()?;
        if std::mem::take(&mut steer.focus_pending) {
            let handle = steer
                .composer
                .read(cx)
                .editor
                .read(cx)
                .focus_handle()
                .clone();
            window.focus(&handle, cx);
        }
        let p = &self.palette;
        let term_reveal = steer.terminal.clone();
        let wb_reveal = self.workbench.clone();
        let label = steer.target_label.clone();
        let composer = steer.composer.clone();

        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .bg(hsla(p.chrome))
                .border_t_1()
                .border_color(hsla(p.hairline_strong))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(hsla(p.hairline))
                        .child(icon("message-square-plus", 12., p.accent))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(p.text))
                                .child(format!("Steering {label}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child("· sends directly without leaving Agent Activity"),
                        )
                        .child(div().flex_1())
                        .child(
                            chrome_button(
                                "act-steer-open-terminal",
                                "Open in Terminal",
                                None,
                                ButtonKind::Secondary,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.close_steer(window, cx);
                                    if let Some(t) = term_reveal.upgrade() {
                                        let wb = wb_reveal.clone();
                                        window.defer(cx, move |window, cx| {
                                            let _ = wb.update(cx, |w, cx| {
                                                w.compose_for_terminal(&t, window, cx);
                                            });
                                        });
                                    }
                                },
                            )),
                        )
                        .child(
                            chrome_button(
                                "act-steer-close",
                                "Close",
                                None,
                                ButtonKind::Ghost,
                                false,
                                p,
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    view.close_steer(window, cx);
                                },
                            )),
                        ),
                )
                .child(composer)
                .into_any_element(),
        )
    }
}

impl Render for AgentActivityView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Propagate theme palette changes applied directly to `self.palette`
        // by `Workbench::apply_theme`.
        if self.content.read(cx).palette != self.palette {
            let palette = self.palette.clone();
            self.content.update(cx, |content, _| {
                content.palette = palette.clone();
            });
            if let Some(steer) = &self.steer {
                if let Some(wb) = self.workbench.upgrade() {
                    let theme = wb.read(cx).theme.clone();
                    steer
                        .composer
                        .update(cx, |c, cx| c.set_theme(theme, palette, cx));
                }
            }
            let content = self.content.clone();
            gpui_kit::App::defer(cx, move |cx| {
                content.update(cx, |_, cx| cx.notify());
            });
        }

        // Wake the refresh loop if hidden earlier or new activity arrived.
        let needs_refresh = !self.was_visible
            || self.dirty
            || agent_messages::activity_view_revision() != self.last_revision;
        if needs_refresh {
            self.was_visible = true;
            self.dirty = true;
            let _ = self.wake_tx.try_send(());
        }
        self.ensure_spinner(window, cx);

        // Two-way sync (2/2): when the user drags the scrollbar thumb or clicks
        // the scrollbar track, render `self.content` uncached on that frame for
        // zero-lag scrolling, and re-record `kept`'s cached state once settled.
        // During all 60–144 FPS scrollbar hover/fade frames (`scroll_dirty == false`),
        // `kept(&self.content)` is 100% cached!
        let actively_scrolled = self.scroll_dirty.take() || self.scroll_dragging.get();
        let content_el = if actively_scrolled {
            let content = self.content.clone();
            if !self.scroll_dragging.get() {
                gpui_kit::App::defer(cx, move |cx| {
                    content.update(cx, |_, cx| cx.notify());
                });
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
            )
        };

        let steer_bar = self.render_steer_bar(window, cx);

        div()
            .id("agent-activity-view")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(content_el)
                    .child(self.scrollbar.clone())
                    .child(self.rings.clone()),
            )
            .when_some(steer_bar, |d, bar| d.child(bar))
    }
}

// MARK: Cross-worktree overlap inspection dialog (mirrors `task_sidebar.rs`)

struct ActivityOverlapDialog {
    palette: ChromePalette,
    workbench: WeakEntity<Workbench>,
    workspace_id: u64,
    path: String,
    main: String,
    pairs: Vec<Pair>,
    conflicts: HashMap<String, Option<Vec<String>>>,
    scroll: ScrollHandle,
}

impl ActivityOverlapDialog {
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

impl Render for ActivityOverlapDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let mut column = div()
            .id("activity-overlaps")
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
                    .and_then(|res| res.as_ref())
                    .is_some_and(|c| c.contains(file));
                let target = Path::new(&self.path).join(file);
                let (workbench, id) = (self.workbench.clone(), self.workspace_id);
                files = files.child(
                    div()
                        .id(("act-overlap-file", n * 100 + f))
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
                                w.open_file(&target, window, cx);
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
                    ("act-overlap-check", n),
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
                                    ("act-overlap-move", n),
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
                                        w.present_new_task(index, true, window, cx);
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

impl Workbench {
    /// Open or reveal the workspace's Agent Activity tab (reusing an existing
    /// tab like `ProblemsView`).
    pub(crate) fn show_agent_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Surface::AgentActivity(view)) =
            self.reveal_tool(|s| matches!(s, Surface::AgentActivity(_)), window, cx)
        {
            let view = view.clone();
            gpui_kit::App::defer(cx, move |cx| {
                view.update(cx, |view, cx| {
                    view.refresh_now(cx);
                    let _ = view.wake_tx.try_send(());
                });
            });
            return;
        }
        let palette = self.palette.clone();
        let workbench = cx.entity().downgrade();
        let view = cx.new(|cx| AgentActivityView::new(palette, workbench, cx));
        let index = self.active;
        self.add_tab(index, Surface::AgentActivity(view), window, cx);
    }
}
