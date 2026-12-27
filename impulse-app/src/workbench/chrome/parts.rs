//! The window's chrome as views of their own: the titlebar, the sidebar's
//! sections and the status bar, each kept as drawn until told that what it
//! shows changed. The workbench draws the window's root for every frame,
//! whatever asked for it (a terminal's output, a caret, a hover), so what
//! it draws there itself has to be cheap.
//!
//! A part draws from the workbench's state with the workbench's own methods
//! (`Workbench::draw_part`). `cx.notify()` on the workbench redraws every
//! part, so whatever changes its state only has to notify it as ever.
//! State held elsewhere that the chrome shows has to reach the workbench:
//! `follow` for a pane's view, observers for the stores, and
//! `sync_chrome` for what is only known as a frame is drawn.

use std::cell::{Cell, RefCell};
use std::hash::{Hash as _, Hasher as _};
use std::rc::Rc;

use gpui_kit::{
    div, prelude::*, px, AnyElement, App, Bounds, ContentMask, Context, Div, Entity, EntityId,
    Pixels, Render, StyleRefinement, Subscription, WeakEntity, Window,
};
use impulse_kit::chrome::Rgba as KitRgba;

use crate::workbench::Workbench;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Titlebar,
    /// The far-left 40px vertical Activity Rail.
    ActivityRail,
    /// The Workspaces accordion drawer or the Activity Workspaces scope drawer.
    Workspaces,
    /// The Files drawer or the Changes panel.
    Panel,
    /// Compact Agent & App Context Footer mounted under History and Search drawers.
    ContextFooter,
    StatusBar,
}

/// One part of the chrome.
pub(crate) struct ChromePart {
    part: Part,
    workbench: WeakEntity<Workbench>,
    /// Where it shows working rings, as last drawn.
    rings: Rings,
    /// Shared with `ChromeParts` so `Workbench::has_chrome_rings` never
    /// re-entrantly borrows the `ChromePart` entity during its own render.
    has_rings: Rc<Cell<bool>>,
}

/// A working ring's place in a part: the part only notes it, and
/// `RingLayer` paints the ring there, so that its turning draws no part
/// again.
struct Ring {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    color: KitRgba,
    line_width: f32,
}

type Rings = Rc<RefCell<Vec<Ring>>>;

thread_local! {
    /// The rings of the part whose elements are being made, plus whether any
    /// `ring_place` was emitted during the current `ChromePart::render`.
    static MAKING: RefCell<Option<(Rings, bool)>> = const { RefCell::new(None) };
}

/// The place of a working ring in the part being drawn, or `None` outside
/// one (a popover, a pane), where the ring is painted with what's around it.
pub(crate) fn ring_place(size: f32, line_width: f32, color: KitRgba) -> Option<AnyElement> {
    let rings = MAKING.with(|m| {
        let mut guard = m.borrow_mut();
        let (rings, any) = guard.as_mut()?;
        *any = true;
        Some(rings.clone())
    })?;
    let place = gpui_kit::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            rings.borrow_mut().push(Ring {
                bounds,
                mask: window.content_mask(),
                color,
                line_width,
            })
        },
    );
    Some(place.size(px(size)).flex_none().into_any_element())
}

/// The working rings of the parts, painted over them for every frame.
/// Notified by itself for each step they turn.
pub(crate) struct RingLayer {
    /// The parts on show that can have rings.
    parts: Vec<Entity<ChromePart>>,
}

impl Render for RingLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let parts = self.parts.clone();
        gpui_kit::canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let turn = crate::agents::views::ring_turn();
                for part in parts {
                    for ring in part.read(cx).rings.borrow().iter() {
                        window.with_content_mask(Some(ring.mask), |window| {
                            super::paint_ring_in(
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
                }
            },
        )
        .absolute()
        .size_0()
    }
}

impl Render for ChromePart {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let part = self.part;
        // GPUI draws a kept view once the root's render has returned, so
        // the workbench is free.
        self.rings = Default::default();
        self.has_rings.set(false);
        MAKING.with(|m| *m.borrow_mut() = Some((self.rings.clone(), false)));
        let drawn = self
            .workbench
            .update(cx, |workbench, cx| workbench.draw_part(part, window, cx));
        let any_rings = MAKING.with(|m| m.borrow_mut().take().is_some_and(|(_, any)| any));
        self.has_rings.set(any_rings);
        if any_rings {
            let _ = self
                .workbench
                .update(cx, |workbench, cx| workbench.start_spinner(window, cx));
        }
        if matches!(part, Part::Workspaces | Part::Titlebar | Part::StatusBar) {
            let _ = self.workbench.update(cx, |workbench, cx| {
                workbench.sync_workspaces_elapsed_tick(window, cx);
            });
        }
        div().size_full().flex().flex_col().children(drawn.ok())
    }
}

/// The parts, and what they were last drawn for.
pub(crate) struct ChromeParts {
    titlebar: Entity<ChromePart>,
    activity_rail: Entity<ChromePart>,
    workspaces: Entity<ChromePart>,
    panel: Entity<ChromePart>,
    context_footer: Entity<ChromePart>,
    status_bar: Entity<ChromePart>,
    titlebar_has_rings: Rc<Cell<bool>>,
    workspaces_has_rings: Rc<Cell<bool>>,
    status_bar_has_rings: Rc<Cell<bool>>,
    rings: Entity<RingLayer>,
    /// What `sync_chrome` last saw.
    seen: Option<Seen>,
    /// The focused editor, and what follows its cursor and Vim mode.
    editor: Option<(EntityId, [Subscription; 2])>,
}

/// What the chrome shows that changes without anything notifying the
/// workbench.
#[derive(PartialEq)]
struct Seen {
    restricted: bool,
    /// The titlebar leaves no room for the Mac's window buttons then.
    full_screen: bool,
    /// Active GPUI drag state: `kept()` bypasses `.cached()` during drags so
    /// `drag_over` styles and `on_drop` listeners evaluate live, and leaving a
    /// drag refreshes the cached chrome cleanly.
    active_drag: bool,
    repository: Option<EntityId>,
    tree_root: std::path::PathBuf,
    /// The workspaces with their branches, tab counts, and collapsed state.
    workspaces: u64,
    /// Queued non-modal agent requests and Finish-ready count.
    pending_requests: (u64, usize),
    /// The Agents button: the messages' revision (one may be held behind a
    /// draft), whether its menu is open and Agent Activity on screen.
    activity: (u64, (bool, bool)),
    /// Checkpoint turns revision so StatusBar's Review Turn / Turns controls
    /// update when background snapshots finish.
    checkpoints: u64,
}

impl ChromeParts {
    pub(crate) fn new(cx: &mut Context<Workbench>) -> Self {
        let workbench = cx.weak_entity();
        let mut part = |part, has_rings: Rc<Cell<bool>>| {
            let workbench = workbench.clone();
            cx.new(|_| ChromePart {
                part,
                workbench,
                rings: Default::default(),
                has_rings,
            })
        };
        let titlebar_has_rings = Rc::new(Cell::new(false));
        let workspaces_has_rings = Rc::new(Cell::new(false));
        let status_bar_has_rings = Rc::new(Cell::new(false));
        ChromeParts {
            titlebar: part(Part::Titlebar, titlebar_has_rings.clone()),
            activity_rail: part(Part::ActivityRail, Rc::new(Cell::new(false))),
            workspaces: part(Part::Workspaces, workspaces_has_rings.clone()),
            panel: part(Part::Panel, Rc::new(Cell::new(false))),
            context_footer: part(Part::ContextFooter, Rc::new(Cell::new(false))),
            status_bar: part(Part::StatusBar, status_bar_has_rings.clone()),
            titlebar_has_rings,
            workspaces_has_rings,
            status_bar_has_rings,
            rings: cx.new(|_| RingLayer { parts: Vec::new() }),
            seen: None,
            editor: None,
        }
    }

    pub(crate) fn part(&self, part: Part) -> &Entity<ChromePart> {
        match part {
            Part::Titlebar => &self.titlebar,
            Part::ActivityRail => &self.activity_rail,
            Part::Workspaces => &self.workspaces,
            Part::Panel => &self.panel,
            Part::ContextFooter => &self.context_footer,
            Part::StatusBar => &self.status_bar,
        }
    }
}

/// `view` laid out at `style` and kept as drawn until it's notified, its
/// bounds change or the whole window is refreshed. While a screen reader is
/// attached it's drawn for every frame: GPUI leaves a kept view's nodes out
/// of the accessibility tree. In a snapshot with a popover open it's drawn
/// for every frame too, as the probe telling where that is has to be. While a
/// GPUI drag is active it's also drawn live so `drag_over` styles and
/// `on_drop` handlers inside cached chrome or panes evaluate and fire.
pub(crate) fn kept<V: Render>(
    view: &Entity<V>,
    style: StyleRefinement,
    window: &Window,
    cx: &App,
) -> AnyElement {
    if crate::settings::display_options::screen_reader_active(window)
        || overlay_shown(window)
        || cx.has_active_drag()
    {
        let mut place: Div = div();
        *place.style() = style;
        return place.child(view.clone()).into_any_element();
    }
    view.clone().cached(style).into_any_element()
}

#[cfg(debug_assertions)]
fn overlay_shown(window: &Window) -> bool {
    crate::debug_snapshot::overlay_shown(window)
}

#[cfg(not(debug_assertions))]
fn overlay_shown(_: &Window) -> bool {
    false
}

/// Zero-allocation snapshot of what the chrome parts show of a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TerminalFollowKey {
    /// Tab-displayed fields (`chrome_title`, `takes_grid`, `progress`,
    /// `session_status`, `agent`, `state`, `needs_attention`).
    tab_key: u64,
    /// Terminal working directory (shown in `StatusBar` and Scratch `Panel`).
    cwd_hash: u64,
    /// Workspace-row fields (`progress`, `needs_attention`, `agent`, `state`,
    /// `has_running_subagent`).
    workspace_key: u64,
    /// Window-level agent summary (`agents_button` in `Titlebar`).
    window_agent_key: u64,
    /// Focused-terminal fields displayed in the unified `StatusBar`
    /// (`command_running`, `shell_name`, agent state, `status_message`,
    /// subagent counts, `completed_turns`, checkpoint turns, held messages).
    status_bar_key: u64,
}

impl TerminalFollowKey {
    fn of(t: &crate::terminal::view::TerminalView) -> Self {
        let cwd_hash = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            t.cwd.hash(&mut hasher);
            hasher.finish()
        };
        let running_subagents = t.agent.subagents.running_count();
        let total_subagents = t.agent.subagents.all().len();
        let turn_count = crate::agents::checkpoints::turn_count(&t.agent.id);
        let held_message = crate::agents::messages::held_for_draft(&t.agent.id).is_some();
        let workspace_key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            crate::terminal::view::hash_progress(&t.progress, &mut hasher);
            t.agent.needs_attention.hash(&mut hasher);
            t.agent.agent.hash(&mut hasher);
            t.agent.machine.state().hash(&mut hasher);
            running_subagents.hash(&mut hasher);
            t.agent.last_tool.hash(&mut hasher);
            t.agent.last_permission_detail.hash(&mut hasher);
            t.agent.status_message.hash(&mut hasher);
            t.agent.last_turn_message.hash(&mut hasher);
            t.agent.completed_turns.hash(&mut hasher);
            hasher.finish()
        };
        let window_agent_key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (&t.agent.agent, t.agent.machine.state()).hash(&mut hasher);
            hasher.finish()
        };
        let status_bar_key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            t.command_running.hash(&mut hasher);
            t.shell_name.hash(&mut hasher);
            t.agent.agent.hash(&mut hasher);
            t.agent.machine.state().hash(&mut hasher);
            t.agent.machine.awaiting_subagents().hash(&mut hasher);
            t.agent.status_message.hash(&mut hasher);
            running_subagents.hash(&mut hasher);
            total_subagents.hash(&mut hasher);
            t.agent.completed_turns.hash(&mut hasher);
            turn_count.hash(&mut hasher);
            held_message.hash(&mut hasher);
            hasher.finish()
        };
        Self {
            tab_key: t.chrome_key(),
            cwd_hash,
            workspace_key,
            window_agent_key,
            status_bar_key,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TerminalChromeRefresh {
    titlebar: bool,
    workspaces: bool,
    status_bar: bool,
    scratch_panel: bool,
}

impl TerminalChromeRefresh {
    fn for_change(
        prev: Option<TerminalFollowKey>,
        now: TerminalFollowKey,
        in_active_ws: bool,
        tabs_in_sidebar: bool,
        ws_tabs_visible_in_sidebar: bool,
        is_focused_terminal: bool,
        is_scratch_workspace: bool,
    ) -> Self {
        if prev == Some(now) {
            return Self::default();
        }
        let tab_changed = prev.is_none_or(|p| p.tab_key != now.tab_key);
        let agent_changed = prev.is_none_or(|p| p.window_agent_key != now.window_agent_key);
        let ws_row_changed = prev.is_none_or(|p| p.workspace_key != now.workspace_key);
        let cwd_changed = prev.is_none_or(|p| p.cwd_hash != now.cwd_hash);
        let status_bar_changed = prev.is_none_or(|p| p.status_bar_key != now.status_bar_key);
        Self {
            titlebar: agent_changed || (tab_changed && in_active_ws && !tabs_in_sidebar),
            workspaces: ws_row_changed || (tab_changed && ws_tabs_visible_in_sidebar),
            status_bar: (cwd_changed || status_bar_changed) && is_focused_terminal,
            scratch_panel: cwd_changed && is_focused_terminal && is_scratch_workspace,
        }
    }
}

impl Workbench {
    /// A part of the chrome, where `place` puts it.
    pub(crate) fn chrome_part(
        &self,
        part: Part,
        place: impl FnOnce(StyleRefinement) -> StyleRefinement,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        kept(self.parts.part(part), place(Default::default()), window, cx)
    }

    /// Whether any chrome part currently shown by `RingLayer` has working rings
    /// on screen.
    pub(crate) fn has_chrome_rings(&self) -> bool {
        self.parts.titlebar_has_rings.get()
            || self.parts.status_bar_has_rings.get()
            || (self.sidebar_shown
                && matches!(
                    self.panel,
                    crate::workbench::SidebarPanel::Workspaces
                        | crate::workbench::SidebarPanel::Activity
                )
                && self.parts.workspaces_has_rings.get())
    }

    /// The working rings of the titlebar, status bar and workspaces' rows,
    /// drawn after them.
    pub(crate) fn ring_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut parts = vec![self.parts.titlebar.clone(), self.parts.status_bar.clone()];
        if self.sidebar_shown
            && matches!(
                self.panel,
                crate::workbench::SidebarPanel::Workspaces
                    | crate::workbench::SidebarPanel::Activity
            )
        {
            parts.push(self.parts.workspaces.clone());
        }
        self.parts.rings.update(cx, |layer, _| layer.parts = parts);
        self.parts.rings.clone().into_any_element()
    }

    /// Draw the working rings of the chrome a step further, in the layer
    /// over it.
    pub(crate) fn turn_rings(&self, cx: &mut Context<Self>) {
        self.parts.rings.update(cx, |_, cx| cx.notify());
    }

    fn draw_part(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match part {
            Part::Titlebar => self.titlebar(window, cx).into_any_element(),
            Part::ActivityRail => self.activity_rail(cx).into_any_element(),
            Part::Workspaces => self.workspaces_or_activity_drawer(cx),
            Part::Panel => self.panel(window, cx),
            Part::ContextFooter => self.context_footer(cx),
            Part::StatusBar => self.status_bar(cx).into_any_element(),
        }
    }

    /// Every part is drawn again in the next frame.
    pub(crate) fn refresh_chrome(&self, cx: &mut Context<Self>) {
        for part in [
            Part::Titlebar,
            Part::ActivityRail,
            Part::Workspaces,
            Part::Panel,
            Part::ContextFooter,
            Part::StatusBar,
        ] {
            self.refresh_part(part, cx);
        }
    }

    pub(crate) fn refresh_part(&self, part: Part, cx: &mut Context<Self>) {
        self.parts.part(part).update(cx, |_, cx| cx.notify());
    }

    /// The chrome is drawn again when `key` of `view` changes: what it
    /// shows of a pane, whose view notifies for every change of its own.
    pub(crate) fn follow<V: 'static, K: PartialEq + 'static>(
        view: &Entity<V>,
        key: impl Fn(&V, &App) -> K + 'static,
        cx: &mut Context<Self>,
    ) {
        let mut shown = None;
        cx.observe(view, move |_, view, cx| {
            let now = Some(key(view.read(cx), cx));
            if shown != now {
                shown = now;
                cx.notify();
            }
        })
        .detach();
    }

    /// Selective chrome-part invalidation for a terminal: avoids heap
    /// allocations on terminal notifications and refreshes only the chrome
    /// parts whose displayed state actually changed.
    pub(crate) fn follow_terminal(
        terminal: &Entity<crate::terminal::view::TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let mut shown = Some(TerminalFollowKey::of(terminal.read(cx)));
        cx.observe(terminal, move |workbench, terminal, cx| {
            let now = TerminalFollowKey::of(terminal.read(cx));
            if shown == Some(now) {
                return;
            }
            let prev = shown.replace(now);
            let ws_index = workbench.workspaces.iter().position(|ws| {
                ws.all_surfaces().any(|s| {
                    s.terminal()
                        .is_some_and(|t| t.entity_id() == terminal.entity_id())
                })
            });
            let in_active_ws = ws_index == Some(workbench.active);
            let tabs_in_sidebar = workbench.tabs_in_sidebar(cx);
            let ws_tabs_visible_in_sidebar = ws_index.is_some_and(|idx| {
                let key = crate::tasks::group_key(&workbench.workspaces[idx]);
                !workbench.repository_collapsed(&key)
                    || (idx == workbench.active && tabs_in_sidebar)
            });
            let is_focused_terminal = workbench
                .focused_surface()
                .and_then(crate::workbench::workspace::Surface::terminal)
                .is_some_and(|f| f.entity_id() == terminal.entity_id());
            let is_scratch_workspace =
                workbench.workspace().kind == crate::workbench::workspace::Kind::Scratch;
            let refresh = TerminalChromeRefresh::for_change(
                prev,
                now,
                in_active_ws,
                tabs_in_sidebar,
                ws_tabs_visible_in_sidebar,
                is_focused_terminal,
                is_scratch_workspace,
            );
            if refresh.titlebar {
                workbench.refresh_part(Part::Titlebar, cx);
            }
            if refresh.workspaces {
                workbench.refresh_part(Part::Workspaces, cx);
                workbench.refresh_part(Part::ActivityRail, cx);
                match workbench.panel {
                    crate::workbench::SidebarPanel::Files => {
                        workbench.refresh_part(Part::Panel, cx);
                    }
                    crate::workbench::SidebarPanel::History
                    | crate::workbench::SidebarPanel::Search => {
                        workbench.refresh_part(Part::ContextFooter, cx);
                    }
                    _ => {}
                }
            }
            if refresh.status_bar || (refresh.titlebar && workbench.activity_shown().1) {
                workbench.refresh_part(Part::StatusBar, cx);
            }
            if refresh.scratch_panel {
                workbench.refresh_part(Part::Panel, cx);
            }
            // Pane headers render inside `Workbench::render`: redraw when a
            // terminal visible in the active tab changes cwd or agent state.
            let in_active_tab = in_active_ws
                && workbench.workspace().active_tab().is_some_and(|tab| {
                    tab.panes.values().any(|s| {
                        s.terminal()
                            .is_some_and(|t| t.entity_id() == terminal.entity_id())
                    })
                });
            if in_active_tab
                && prev.is_some_and(|p| {
                    p.cwd_hash != now.cwd_hash
                        || p.tab_key != now.tab_key
                        || p.workspace_key != now.workspace_key
                })
            {
                cx.notify();
            }
        })
        .detach();
    }

    /// `follow` for an editor; its cursor is `follow_cursor`'s.
    pub(crate) fn follow_editor(
        editor: &Entity<crate::editor::tab::EditorTab>,
        cx: &mut Context<Self>,
    ) {
        Self::follow(
            editor,
            |e, _| {
                (
                    (
                        e.title.clone(),
                        e.path.clone(),
                        e.notice.clone(),
                        e.display_language.clone(),
                    ),
                    (
                        e.dirty,
                        e.preview,
                        e.tab_size,
                        e.use_spaces,
                        e.line_ending,
                        e.breadcrumb_key(),
                    ),
                )
            },
            cx,
        );
    }

    /// Run for every frame, before the parts: draw them again when
    /// something they show changed without a notify, and follow the focused
    /// editor's cursor.
    pub(crate) fn sync_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_requests.prune_disconnected() {
            crate::agents::messages::bump_activity();
            gpui_kit::App::defer(cx, crate::settings::badge::update);
        }
        let seen = Seen {
            restricted: self.is_restricted(),
            full_screen: window.is_fullscreen(),
            active_drag: cx.has_active_drag(),
            repository: self.git.active.as_ref().map(|r| r.entity_id()),
            tree_root: self.tree_root(cx),
            workspaces: {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                for workspace in &self.workspaces {
                    let key = crate::tasks::group_key(workspace);
                    (
                        workspace.id,
                        &workspace.branch,
                        workspace.tabs.len(),
                        workspace.active,
                        self.repository_collapsed(&key),
                    )
                        .hash(&mut hasher);
                }
                self.active.hash(&mut hasher);
                hasher.finish()
            },
            pending_requests: (
                self.agent_requests.revision(),
                self.finish_ready_items(cx).len(),
            ),
            activity: (
                crate::agents::messages::activity_revision(),
                self.activity_shown(),
            ),
            checkpoints: crate::agents::checkpoints::revision(),
        };
        if self.parts.seen.as_ref() != Some(&seen) {
            self.parts.seen = Some(seen);
            // A notify while drawing is lost: after the frame.
            let this = cx.entity();
            App::defer(cx, move |cx| {
                this.update(cx, |workbench, cx| workbench.refresh_chrome(cx))
            });
        }
        self.follow_cursor(cx);
        self.sync_terminal_chip_context(cx);
        self.sync_files_filter_placeholder(window, cx);
        self.sync_workspaces_elapsed_tick(window, cx);
        self.start_spinner(window, cx);
    }

    /// Pass the active workspace's status-bar context into its visible
    /// terminals so `terminal_input_chips = "divergent"` omits redundant chips.
    fn sync_terminal_chip_context(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace();
        let Some(tab) = workspace.active_tab() else {
            return;
        };
        if !tab.panes.values().any(|s| s.terminal().is_some()) {
            return;
        }
        let diff = crate::git::repository_state::RepositoryStore::summary(&workspace.root, cx)
            .filter(|r| r.changed > 0)
            .map(|r| (r.changed, r.added, r.removed));
        let context = crate::terminal::input_bar::WorkspaceChipContext {
            root: if workspace.kind == crate::workbench::workspace::Kind::Folder {
                workspace.root.to_string_lossy().into_owned()
            } else {
                String::new()
            },
            branch: workspace.branch.clone(),
            default_shell: crate::workbench::workspace::shell_name(),
            diff,
        };
        let to_update: Vec<_> = tab
            .panes
            .values()
            .filter_map(crate::workbench::workspace::Surface::terminal)
            .filter(|t| t.read(cx).workspace_context != context)
            .cloned()
            .collect();
        if !to_update.is_empty() {
            App::defer(cx, move |cx| {
                for terminal in to_update {
                    let context = context.clone();
                    terminal.update(cx, |t, cx| t.set_workspace_context(context, cx));
                }
            });
        }
    }

    /// The status bar's cursor and Vim mode, which move with every key:
    /// only it is drawn again.
    fn follow_cursor(&mut self, cx: &mut Context<Self>) {
        let editor = self.active_editor().cloned();
        let followed = self.parts.editor.as_ref().map(|(id, _)| *id);
        if followed == editor.as_ref().map(|e| e.entity_id()) {
            return;
        }
        self.parts.editor = editor.map(|editor| {
            let shown = std::rc::Rc::new(std::cell::RefCell::new(None));
            let moved = |weak: WeakEntity<crate::editor::tab::EditorTab>| {
                let shown = shown.clone();
                move |workbench: &mut Workbench, cx: &mut Context<Workbench>| {
                    let Some(editor) = weak.upgrade() else {
                        return;
                    };
                    let editor = editor.read(cx);
                    let now = Some((editor.cursor(cx), editor.vim_status(cx)));
                    if *shown.borrow() != now {
                        *shown.borrow_mut() = now;
                        workbench.refresh_part(Part::StatusBar, cx);
                    }
                }
            };
            let (text_moved, tab_changed) = (moved(editor.downgrade()), moved(editor.downgrade()));
            let state = editor.read(cx).state.clone();
            let observers = [
                cx.observe(&state, move |workbench, _, cx| text_moved(workbench, cx)),
                cx.observe(&editor, move |workbench, _, cx| tab_changed(workbench, cx)),
            ];
            (editor.entity_id(), observers)
        });
    }

    /// The sidebar's panel: the Changes panel or the Files drawer.
    fn panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.panel {
            crate::workbench::SidebarPanel::Changes => self.changes_panel(window, cx),
            _ => self.files_drawer(window, cx).into_any_element(),
        }
    }

    /// A part of its own height, the width of what it's in.
    pub(crate) fn bar(&self, part: Part, height: f32, window: &Window, cx: &App) -> AnyElement {
        self.chrome_part(part, |s| s.w_full().flex_none().h(px(height)), window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalChromeRefresh, TerminalFollowKey};

    fn base_key() -> TerminalFollowKey {
        TerminalFollowKey {
            tab_key: 1,
            cwd_hash: 2,
            workspace_key: 3,
            window_agent_key: 4,
            status_bar_key: 5,
        }
    }

    #[test]
    fn unchanged_key_refreshes_nothing() {
        let k = base_key();
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(k), k, true, false, true, true, true),
            TerminalChromeRefresh::default()
        );
    }

    #[test]
    fn cwd_only_change_never_refreshes_titlebar_or_workspaces() {
        let prev = base_key();
        let next = TerminalFollowKey {
            cwd_hash: 99,
            ..prev
        };
        // Focused terminal in folder workspace: only StatusBar refreshes.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, true, true, false),
            TerminalChromeRefresh {
                status_bar: true,
                ..Default::default()
            }
        );
        // Focused terminal in Scratch workspace: StatusBar + Scratch panel refresh.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, true, true, true),
            TerminalChromeRefresh {
                status_bar: true,
                scratch_panel: true,
                ..Default::default()
            }
        );
        // Unfocused terminal: nothing refreshes.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, true, false, true),
            TerminalChromeRefresh::default()
        );
    }

    #[test]
    fn tab_only_change_skips_titlebar_when_tabs_in_sidebar() {
        let prev = base_key();
        let next = TerminalFollowKey {
            tab_key: 42,
            ..prev
        };
        // Tabs in titlebar, collapsed sidebar workspace: Titlebar only.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, false, true, false),
            TerminalChromeRefresh {
                titlebar: true,
                ..Default::default()
            }
        );
        // Tabs in sidebar: Titlebar skipped, Workspaces refreshed.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, true, true, true, false),
            TerminalChromeRefresh {
                workspaces: true,
                ..Default::default()
            }
        );
        // Background collapsed workspace: neither Titlebar nor Workspaces.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, false, false, false, false, false),
            TerminalChromeRefresh::default()
        );
        // Background expanded workspace: Workspaces only.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, false, false, true, false, false),
            TerminalChromeRefresh {
                workspaces: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn workspace_row_only_change_refreshes_workspaces_only() {
        let prev = base_key();
        let next = TerminalFollowKey {
            workspace_key: 77,
            ..prev
        };
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, false, true, false),
            TerminalChromeRefresh {
                workspaces: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn window_agent_change_always_refreshes_titlebar() {
        let prev = base_key();
        let next = TerminalFollowKey {
            window_agent_key: 88,
            ..prev
        };
        // Even in a background workspace with tabs in sidebar, Titlebar updates
        // its window-level Agents button.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, false, true, false, false, false),
            TerminalChromeRefresh {
                titlebar: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn status_bar_key_change_refreshes_status_bar_only_when_focused() {
        let prev = base_key();
        let next = TerminalFollowKey {
            status_bar_key: 99,
            ..prev
        };
        // Focused terminal: StatusBar refreshes (command_running, agent status,
        // subagents, checkpoints, etc.) without invalidating Titlebar/Workspaces.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, true, true, true),
            TerminalChromeRefresh {
                status_bar: true,
                ..Default::default()
            }
        );
        // Unfocused terminal: StatusBar does not refresh.
        assert_eq!(
            TerminalChromeRefresh::for_change(Some(prev), next, true, false, true, false, true),
            TerminalChromeRefresh::default()
        );
    }
}
