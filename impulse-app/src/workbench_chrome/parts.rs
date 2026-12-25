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

use std::cell::RefCell;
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
    /// The sidebar's Workspaces section.
    Workspaces,
    /// The row over the sidebar's panel: its segments and actions.
    PanelHeader,
    /// The file tree or the Changes panel.
    Panel,
    StatusBar,
}

/// One part of the chrome.
pub(crate) struct ChromePart {
    part: Part,
    workbench: WeakEntity<Workbench>,
    /// Where it shows working rings, as last drawn.
    rings: Rings,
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
    /// The rings of the part whose elements are being made.
    static MAKING: RefCell<Option<Rings>> = const { RefCell::new(None) };
}

/// The place of a working ring in the part being drawn, or `None` outside
/// one (a popover, a pane), where the ring is painted with what's around it.
pub(crate) fn ring_place(size: f32, line_width: f32, color: KitRgba) -> Option<AnyElement> {
    let rings = MAKING.with(|m| m.borrow().clone())?;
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
                let turn = crate::agent_views::ring_turn();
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
        MAKING.with(|m| *m.borrow_mut() = Some(self.rings.clone()));
        let drawn = self
            .workbench
            .update(cx, |workbench, cx| workbench.draw_part(part, window, cx));
        MAKING.with(|m| *m.borrow_mut() = None);
        div().size_full().flex().flex_col().children(drawn.ok())
    }
}

/// The parts, and what they were last drawn for.
pub(crate) struct ChromeParts {
    titlebar: Entity<ChromePart>,
    workspaces: Entity<ChromePart>,
    panel_header: Entity<ChromePart>,
    panel: Entity<ChromePart>,
    status_bar: Entity<ChromePart>,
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
    repository: Option<EntityId>,
    tree_root: std::path::PathBuf,
    /// The workspaces with their branches, and the collapsed repositories.
    workspaces: u64,
    /// Queued non-modal agent requests and Finish-ready count.
    pending_requests: (u64, usize),
    /// Titlebar Agent Activity button state (message/wait revision, running
    /// subagent count, whether the Agent Activity tab is focused).
    activity: (u64, usize, bool),
}

impl ChromeParts {
    pub(crate) fn new(cx: &mut Context<Workbench>) -> Self {
        let workbench = cx.weak_entity();
        let mut part = |part| {
            let workbench = workbench.clone();
            cx.new(|_| ChromePart {
                part,
                workbench,
                rings: Default::default(),
            })
        };
        ChromeParts {
            titlebar: part(Part::Titlebar),
            workspaces: part(Part::Workspaces),
            panel_header: part(Part::PanelHeader),
            panel: part(Part::Panel),
            status_bar: part(Part::StatusBar),
            rings: cx.new(|_| RingLayer { parts: Vec::new() }),
            seen: None,
            editor: None,
        }
    }

    pub(crate) fn part(&self, part: Part) -> &Entity<ChromePart> {
        match part {
            Part::Titlebar => &self.titlebar,
            Part::Workspaces => &self.workspaces,
            Part::PanelHeader => &self.panel_header,
            Part::Panel => &self.panel,
            Part::StatusBar => &self.status_bar,
        }
    }
}

/// `view` laid out at `style` and kept as drawn until it's notified, its
/// bounds change or the whole window is refreshed. While a screen reader is
/// attached it's drawn for every frame: GPUI leaves a kept view's nodes out
/// of the accessibility tree. In a snapshot with a popover open it's drawn
/// for every frame too, as the probe telling where that is has to be.
pub(crate) fn kept<V: Render>(
    view: &Entity<V>,
    style: StyleRefinement,
    window: &Window,
) -> AnyElement {
    if crate::display_options::screen_reader_active(window) || overlay_shown(window) {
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
#[derive(Clone, Copy, PartialEq, Eq)]
struct TerminalFollowKey {
    chrome_key: u64,
    cwd_hash: u64,
    workspace_key: u64,
    window_agent_key: u64,
}

impl TerminalFollowKey {
    fn of(t: &crate::terminal_view::TerminalView) -> Self {
        let cwd_hash = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            t.cwd.hash(&mut hasher);
            hasher.finish()
        };
        let workspace_key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            crate::terminal_view::hash_progress(&t.progress, &mut hasher);
            t.agent.needs_attention.hash(&mut hasher);
            t.agent.agent.hash(&mut hasher);
            t.agent.machine.state().hash(&mut hasher);
            t.agent.subagents.revision().hash(&mut hasher);
            hasher.finish()
        };
        let window_agent_key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (
                &t.agent.agent,
                t.agent.machine.state(),
                t.agent.machine.since(),
                t.agent.needs_attention,
                &t.agent.status_message,
                t.agent.subagents.revision(),
            )
                .hash(&mut hasher);
            hasher.finish()
        };
        Self {
            chrome_key: t.chrome_key(),
            cwd_hash,
            workspace_key,
            window_agent_key,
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
    ) -> AnyElement {
        kept(self.parts.part(part), place(Default::default()), window)
    }

    /// The working rings of the titlebar and the workspaces' rows, drawn
    /// after them.
    pub(crate) fn ring_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut parts = vec![self.parts.titlebar.clone()];
        if self.sidebar_shown {
            parts.push(self.parts.workspaces.clone());
        }
        self.parts.rings.update(cx, |layer, _| layer.parts = parts);
        self.parts.rings.clone().into_any_element()
    }

    /// Draw the working rings a step further: the layer over the chrome,
    /// and the titlebar too while its agents inbox is open.
    pub(crate) fn turn_rings(&self, cx: &mut Context<Self>) {
        self.parts.rings.update(cx, |_, cx| cx.notify());
        if self.inbox_shown.get() {
            self.refresh_part(Part::Titlebar, cx);
        }
    }

    fn draw_part(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match part {
            Part::Titlebar => self.titlebar(window, cx).into_any_element(),
            Part::Workspaces => self.workspaces_section(cx).into_any_element(),
            Part::PanelHeader => self.panel_header(window, cx).into_any_element(),
            Part::Panel => self.panel(window, cx),
            Part::StatusBar => self.status_bar(cx).into_any_element(),
        }
    }

    /// Every part is drawn again in the next frame.
    pub(crate) fn refresh_chrome(&self, cx: &mut Context<Self>) {
        for part in [
            Part::Titlebar,
            Part::Workspaces,
            Part::PanelHeader,
            Part::Panel,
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
        terminal: &Entity<crate::terminal_view::TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let mut shown = Some(TerminalFollowKey::of(terminal.read(cx)));
        cx.observe(terminal, move |workbench, terminal, cx| {
            let now = TerminalFollowKey::of(terminal.read(cx));
            if shown.as_ref() == Some(&now) {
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
            let agent_changed = prev
                .as_ref()
                .is_none_or(|p| p.window_agent_key != now.window_agent_key);
            let ws_row_changed = prev
                .as_ref()
                .is_none_or(|p| p.workspace_key != now.workspace_key);
            let cwd_changed = prev.as_ref().is_none_or(|p| p.cwd_hash != now.cwd_hash);
            if in_active_ws || agent_changed || workbench.inbox_shown.get() {
                workbench.refresh_part(Part::Titlebar, cx);
            }
            if ws_row_changed
                || ws_index.is_some_and(|idx| {
                    workbench.workspaces[idx].expanded
                        || (idx == workbench.active
                            && crate::settings_store::SettingsStore::get(cx).sidebar_tabs)
                })
            {
                workbench.refresh_part(Part::Workspaces, cx);
            }
            if cwd_changed
                && workbench
                    .focused_surface()
                    .and_then(crate::workspace::Surface::terminal)
                    .is_some_and(|f| f.entity_id() == terminal.entity_id())
            {
                workbench.refresh_part(Part::StatusBar, cx);
                if workbench.workspace().kind == crate::workspace::Kind::Scratch {
                    workbench.refresh_part(Part::PanelHeader, cx);
                    workbench.refresh_part(Part::Panel, cx);
                }
            }
        })
        .detach();
    }

    /// `follow` for an editor; its cursor is `follow_cursor`'s.
    pub(crate) fn follow_editor(
        editor: &Entity<crate::editor_tab::EditorTab>,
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
            crate::agent_messages::bump_activity();
            gpui_kit::App::defer(cx, crate::badge::update);
        }
        let seen = Seen {
            restricted: self.is_restricted(),
            full_screen: window.is_fullscreen(),
            repository: self.git.active.as_ref().map(|r| r.entity_id()),
            tree_root: self.tree_root(cx),
            workspaces: {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                for workspace in &self.workspaces {
                    (workspace.id, &workspace.branch).hash(&mut hasher);
                }
                (self.active, self.collapsed_repositories.len()).hash(&mut hasher);
                hasher.finish()
            },
            pending_requests: (
                self.agent_requests.revision(),
                self.finish_ready_items(cx).len(),
            ),
            activity: (
                crate::agent_messages::activity_revision(),
                self.running_subagent_count(cx),
                matches!(
                    self.focused_surface(),
                    Some(crate::workspace::Surface::AgentActivity(_))
                ),
            ),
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
        self.start_spinner(window, cx);
    }

    /// Pass the active workspace's status-bar context into its visible
    /// terminals so `terminal_input_chips = "divergent"` omits redundant chips.
    fn sync_terminal_chip_context(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace();
        let diff = crate::repository_state::RepositoryStore::summary(&workspace.root, cx)
            .filter(|r| r.changed > 0)
            .map(|r| (r.changed, r.added, r.removed));
        let context = crate::terminal_input_bar::WorkspaceChipContext {
            root: if workspace.kind == crate::workspace::Kind::Folder {
                workspace.root.to_string_lossy().into_owned()
            } else {
                String::new()
            },
            branch: workspace.branch.clone(),
            default_shell: crate::workspace::shell_name(),
            diff,
        };
        let Some(tab) = workspace.active_tab() else {
            return;
        };
        let to_update: Vec<_> = tab
            .panes
            .values()
            .filter_map(crate::workspace::Surface::terminal)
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
            let moved = |weak: WeakEntity<crate::editor_tab::EditorTab>| {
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

    /// The sidebar's panel: the file tree, also under Search's field until
    /// there's a query, or the Changes panel.
    fn panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.panel {
            crate::workbench::SidebarPanel::Changes => self.changes_panel(window, cx),
            _ => self.files_panel(cx).into_any_element(),
        }
    }

    /// A part of its own height, the width of what it's in.
    pub(crate) fn bar(&self, part: Part, height: f32, window: &Window) -> AnyElement {
        self.chrome_part(part, |s| s.w_full().flex_none().h(px(height)), window)
    }
}
