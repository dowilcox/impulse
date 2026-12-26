//! A tab's panes, as `PaneLayoutView` lays them out: the `LayoutTree`'s
//! splits side by side with 1pt hairline gaps that can be dragged (a
//! double-click evens out the split), 28pt per-pane headers (merged cleanly
//! with Editor breadcrumbs so vertical height is never doubled), drag-to-
//! rearrange splits and extract-to-tab, inactive panes dimmed, a 2pt accent
//! bar on the focused one, and a zoomed pane shown alone. Clicking in a
//! pane focuses it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Position;
use gpui_kit::component::Sizable as _;
use gpui_kit::{
    canvas, deferred, div, prelude::*, px, relative, size, svg, AnyElement, App, Bounds,
    ClipboardItem, Context, DragMoveEvent, Entity, EntityId, FontFeatures, FontWeight, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Window,
};
use impulse_kit::chrome::metrics;
use impulse_kit::layout_tree::{
    drop_zone, LayoutRect, LayoutTree, PaneDirection, PaneDropZone, SplitAxis,
};
use impulse_kit::listening_ports::ListeningPort;

use crate::context_menu::{DropdownMenuButton as _, MenuSpec};
use crate::editor_tab::EditorTab;
use crate::repository_state::RepositoryStore;
use crate::settings_store::SettingsStore;
use crate::terminal_view::TerminalView;
use crate::workbench::Workbench;
use crate::workbench_chrome::{abbreviate_home, hsla, icon, parts::kept, with_shortcut};
use crate::workspace::{PaneId, Surface, Tab};

/// The 1pt gap between panes.
const GAP: f32 = 1.0;
/// Panes can't be dragged narrower or shorter than this.
const MINIMUM_PANE: f32 = 80.0;
/// How far one Grow Pane moves an edge, as a share of the split.
const RESIZE_STEP: f64 = 0.05;
/// Compact height shared by per-pane headers and editor breadcrumbs.
pub(crate) const PANE_HEADER_HEIGHT: f32 = metrics::PANE_HEADER_HEIGHT;
/// Outer edge fraction of a pane that triggers re-splitting rather than swapping.
const DROP_EDGE_FRACTION: f64 = 0.28;
/// Max sibling directory entries shown in a breadcrumb folder menu.
const MAX_BREADCRUMB_ENTRIES: usize = 60;
/// Max trailing directory segments shown individually in editor breadcrumbs
/// before collapsing leading ancestors into a clickable `…` segment.
const MAX_VISIBLE_BREADCRUMB_DIRS: usize = 2;
/// Width/height of the invisible resize grip straddling a 1px divider.
const DIVIDER_GRIP: f32 = GAP + 6.0;

thread_local! {
    static DRAGGING_PANE: std::cell::Cell<Option<(u64, PaneId)>> =
        const { std::cell::Cell::new(None) };
}

/// Currently dragged pane `(tab_id, pane_id)`, automatically cleared once no
/// GPUI drag is active.
fn dragging_pane_id(cx: &App) -> Option<(u64, PaneId)> {
    if cx.has_active_drag() {
        DRAGGING_PANE.with(std::cell::Cell::get)
    } else {
        DRAGGING_PANE.with(|c| c.set(None));
        None
    }
}

/// Clear and return the tracked dragged pane, if any.
fn take_dragging_pane() -> Option<(u64, PaneId)> {
    DRAGGING_PANE.with(|c| c.replace(None))
}

/// Where each split of each tab was drawn, for turning a drag into a ratio.
pub type SplitBounds = Rc<RefCell<HashMap<(u64, Vec<usize>), Bounds<Pixels>>>>;

/// Where each side-by-side editor/preview pane was drawn, for dragging its divider.
pub type PreviewBounds = Rc<RefCell<HashMap<EntityId, Bounds<Pixels>>>>;

/// Payload carried while dragging a pane header to rearrange splits or extract
/// a pane into its own tab.
#[derive(Clone, Debug)]
pub(crate) struct DraggedPane {
    pub tab_id: u64,
    pub pane_id: PaneId,
    pub title: String,
}

enum PanePreviewIcon {
    Agent(impulse_kit::agents::state_machine::AgentState),
    FileImage(String),
    Glyph {
        name: &'static str,
        color: impulse_kit::chrome::Rgba,
    },
}

/// Floating card preview shown while dragging a pane header, mirroring the
/// actual pane header (icon, title/path, status) rather than a generic pill.
struct PaneDragPreview {
    palette: Option<impulse_kit::chrome::ChromePalette>,
    icon: PanePreviewIcon,
    primary: String,
    subtitle: Option<String>,
    subtitle_is_terminal_cwd: bool,
    mono_family: Option<SharedString>,
    dirty: bool,
    agent_badge: Option<(String, bool)>,
}

impl PaneDragPreview {
    fn fallback(title: String) -> Self {
        Self {
            palette: None,
            icon: PanePreviewIcon::Glyph {
                name: "file",
                color: impulse_kit::chrome::Rgba::new(0.7, 0.7, 0.7, 1.0),
            },
            primary: title,
            subtitle: None,
            subtitle_is_terminal_cwd: false,
            mono_family: None,
            dirty: false,
            agent_badge: None,
        }
    }
}

fn spawn_pane_drag_preview(
    workbench: &gpui_kit::WeakEntity<Workbench>,
    dragged: &DraggedPane,
    cx: &mut App,
) -> Entity<PaneDragPreview> {
    DRAGGING_PANE.with(|c| c.set(Some((dragged.tab_id, dragged.pane_id))));
    let preview = workbench
        .update(cx, |w, cx| {
            cx.notify();
            w.build_pane_drag_preview(dragged, cx)
        })
        .unwrap_or_else(|_| PaneDragPreview::fallback(dragged.title.clone()));
    cx.new(|_| preview)
}

impl gpui_kit::Render for PaneDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui_kit::IntoElement {
        let Some(p) = self.palette.as_ref() else {
            use gpui_kit::component::ActiveTheme as _;
            let theme = cx.theme();
            return div()
                .px(px(10.))
                .h(px(PANE_HEADER_HEIGHT + 2.))
                .flex()
                .items_center()
                .rounded(px(metrics::RADIUS))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.accent)
                .shadow_lg()
                .opacity(0.94)
                .text_size(px(12.))
                .text_color(theme.popover_foreground)
                .child(self.primary.clone())
                .into_any_element();
        };

        let leading_icon: AnyElement = match &self.icon {
            PanePreviewIcon::Agent(state) => crate::agent_views::agent_glyph(*state, 12., p),
            PanePreviewIcon::FileImage(path) => gpui_kit::img(path.clone())
                .size(px(13.))
                .flex_none()
                .into_any_element(),
            PanePreviewIcon::Glyph { name, color } => icon(name, 12., *color).into_any_element(),
        };

        let mono = self.mono_family.clone();

        div()
            .min_w(px(180.))
            .max_w(px(340.))
            .h(px(PANE_HEADER_HEIGHT + 2.))
            .px(px(10.))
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
            .text_size(px(12.))
            .text_color(hsla(p.text))
            .child(drag_grip(p))
            .child(leading_icon)
            .child(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .max_w(px(180.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(p.text))
                    .child(self.primary.clone()),
            )
            .when_some(self.subtitle.clone(), |d, sub| {
                if self.subtitle_is_terminal_cwd {
                    let mono = mono.clone().unwrap_or_else(|| "JetBrains Mono".into());
                    d.child(
                        div()
                            .flex_none()
                            .font_family(mono.clone())
                            .text_size(px(12.))
                            .text_color(hsla(p.text_tertiary))
                            .child("/"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .font_family(mono)
                            .text_size(px(12.))
                            .text_color(hsla(p.text_tertiary))
                            .child(sub),
                    )
                } else {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
                            .text_size(px(11.5))
                            .text_color(hsla(p.text_tertiary))
                            .child(sub),
                    )
                }
            })
            .when(self.dirty, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(5.))
                        .rounded_full()
                        .bg(hsla(p.accent)),
                )
            })
            .when_some(self.agent_badge.clone(), |d, (label, attention)| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .rounded(px(metrics::RADIUS_SMALL))
                        .bg(hsla(p.raised))
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(if attention {
                            p.attention
                        } else {
                            p.text_secondary
                        }))
                        .child(label),
                )
            })
            .into_any_element()
    }
}

/// A tab with terminals not sized to their panes yet.
struct UnfittedTab {
    layout: LayoutTree<PaneId>,
    zoomed: Option<PaneId>,
    terminals: Vec<(PaneId, Entity<TerminalView>)>,
}

/// Size terminals that haven't been drawn to the panes they'll have, as
/// their tabs would lay them out in `bounds`, the shown tab's area: a shell
/// started in a hidden tab otherwise prints its greeting at 80×24.
fn fit_terminals(
    bounds: Bounds<Pixels>,
    tabs: Vec<UnfittedTab>,
    window: &mut Window,
    cx: &mut App,
) {
    let area = LayoutRect::new(
        0.,
        0.,
        f64::from(f32::from(bounds.size.width)),
        f64::from(f32::from(bounds.size.height)),
    );
    for tab in tabs {
        let frames = tab.layout.frames(area, f64::from(GAP));
        for (id, terminal) in tab.terminals {
            let frame = if tab.zoomed == Some(id) {
                Some(area)
            } else {
                frames.get(&id).copied()
            };
            let Some(frame) = frame else { continue };
            let pane = Bounds::new(
                bounds.origin,
                size(px(frame.width as f32), px(frame.height as f32)),
            );
            terminal.update(cx, |view, cx| view.fit_pane(pane, window, cx));
        }
    }
}

/// OpenType tabular numerals (`tnum`) for aligned ports and line badges.
fn tabular_nums() -> FontFeatures {
    static FEATURES: std::sync::OnceLock<FontFeatures> = std::sync::OnceLock::new();
    FEATURES
        .get_or_init(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// Whether the pane header bar is shown for a pane given the `pane_headers`
/// setting, the tab's pane count, whether the surface is a terminal, and
/// whether the workspace has any active listening ports.
fn should_show_pane_header(
    setting: &str,
    pane_count: usize,
    is_terminal: bool,
    has_ports: bool,
) -> bool {
    match setting {
        "never" => false,
        "always" => true,
        _ => pane_count > 1 || (is_terminal && has_ports),
    }
}

/// Whether dragging a pane header should be advertised and enabled. Single-pane
/// tabs cannot rearrange splits or extract into another tab, so dragging is
/// only enabled when the header is shown on a genuinely split tab.
fn should_enable_pane_drag(show_pane_header: bool, is_split: bool) -> bool {
    show_pane_header && is_split
}

/// Action label shown on the centered hint badge of a pane drop-zone overlay.
fn drop_zone_label(zone: PaneDropZone) -> &'static str {
    match zone {
        PaneDropZone::Center => "Swap",
        PaneDropZone::Edge(PaneDirection::Left) => "Split Left",
        PaneDropZone::Edge(PaneDirection::Right) => "Split Right",
        PaneDropZone::Edge(PaneDirection::Up) => "Split Top",
        PaneDropZone::Edge(PaneDirection::Down) => "Split Bottom",
    }
}

/// Partition breadcrumb `path_segments` into `(collapsed_dirs, visible_dirs, file)`
/// so deep directory trees collapse leading ancestors into a single `…` menu
/// while preserving the trailing parent directories and filename.
#[allow(clippy::type_complexity)]
fn split_breadcrumb_segments(
    segments: Vec<(String, PathBuf, bool)>,
) -> (
    Vec<(String, PathBuf)>,
    Vec<(String, PathBuf)>,
    Option<(String, PathBuf)>,
) {
    let mut dirs = Vec::new();
    let mut file = None;
    for (label, path, is_dir) in segments {
        if is_dir {
            dirs.push((label, path));
        } else {
            file = Some((label, path));
        }
    }
    if dirs.len() > MAX_VISIBLE_BREADCRUMB_DIRS {
        let split_at = dirs.len() - MAX_VISIBLE_BREADCRUMB_DIRS;
        let visible = dirs.split_off(split_at);
        (dirs, visible, file)
    } else {
        (Vec::new(), dirs, file)
    }
}

/// Tooltip describing the primary listening port (and any additional ports).
fn app_port_tooltip(ports: &[ListeningPort]) -> Option<String> {
    let primary = ports.first()?;
    let primary_label = if primary.process.is_empty() {
        format!("Open http://localhost:{}", primary.port)
    } else {
        format!(
            "Open http://localhost:{} ({})",
            primary.port, primary.process
        )
    };
    if ports.len() == 1 {
        return Some(primary_label);
    }
    let all = ports
        .iter()
        .map(|p| {
            if p.process.is_empty() {
                format!(":{}", p.port)
            } else {
                format!(":{} ({})", p.port, p.process)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("{primary_label}\nListening: {all}"))
}

/// Abbreviated working directory for a terminal pane header, falling back to
/// the workspace root when the shell hasn't reported a cwd yet.
fn terminal_header_cwd(cwd: &str, ws_root: &Path) -> String {
    if !cwd.is_empty() {
        abbreviate_home(cwd)
    } else if !ws_root.as_os_str().is_empty() {
        abbreviate_home(&ws_root.to_string_lossy())
    } else {
        String::new()
    }
}

/// Whether `file_path` has any uncommitted modifications in `snapshot`.
fn snapshot_file_has_modifications(snapshot: &impulse_git::RepoSnapshot, file_path: &Path) -> bool {
    let Ok(rel) = file_path.strip_prefix(Path::new(&snapshot.root)) else {
        return false;
    };
    let rel = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if rel.is_empty() {
        return false;
    }
    snapshot.staged.iter().any(|c| c.path == rel)
        || snapshot.unstaged.iter().any(|c| c.path == rel)
        || snapshot.untracked.iter().any(|c| c.path == rel)
        || snapshot.conflicted.iter().any(|c| c.path == rel)
}

/// Whether `file_path` has uncommitted git modifications in `RepositoryStore`.
fn file_has_git_modifications(
    file_path: &Path,
    ws_root: &Path,
    ed_git_root: Option<&str>,
    cx: &App,
) -> bool {
    if file_path.as_os_str().is_empty() {
        return false;
    }
    let state = ed_git_root
        .filter(|r| !r.is_empty())
        .and_then(|r| RepositoryStore::existing(r, cx))
        .or_else(|| {
            let root = ws_root.to_string_lossy();
            let trimmed = root.trim_end_matches('/');
            (!trimmed.is_empty())
                .then(|| RepositoryStore::existing(trimmed, cx))
                .flatten()
        });
    state
        .and_then(|s| {
            s.read(cx)
                .snapshot
                .as_ref()
                .map(|snap| snapshot_file_has_modifications(snap, file_path))
        })
        .unwrap_or(false)
}

/// Contextual `Line N` badge shown in the editor breadcrumb header when a
/// search highlight, peek, or recent jump to a specific line is active.
fn editor_line_badge(
    cursor_line: u32,
    navigated_line: Option<u32>,
    has_active_find_match: bool,
    has_active_peek: bool,
) -> Option<u32> {
    if cursor_line == 0 {
        return None;
    }
    if has_active_find_match || has_active_peek || navigated_line == Some(cursor_line) {
        Some(cursor_line)
    } else {
        None
    }
}

/// Relative display path inside `root`, falling back to `~`-abbreviated path.
fn workspace_relative_path(path: &Path, root: &Path) -> String {
    if path.as_os_str().is_empty() {
        return String::new();
    }
    if let Ok(rel) = path.strip_prefix(root) {
        let rel = rel.to_string_lossy();
        if !rel.is_empty() {
            return rel.into_owned();
        }
    }
    abbreviate_home(&path.to_string_lossy())
}

/// Path segments for the breadcrumb bar: `(label, full_path, is_dir)`.
fn path_segments(path: &Path, root: &Path) -> Vec<(String, PathBuf, bool)> {
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    if let Ok(rel) = path.strip_prefix(root) {
        let components: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if !components.is_empty() {
            let last = components.len() - 1;
            let mut cur = root.to_path_buf();
            return components
                .into_iter()
                .enumerate()
                .map(|(idx, name)| {
                    cur = cur.join(&name);
                    (name, cur.clone(), idx < last)
                })
                .collect();
        }
    }
    let mut out = Vec::new();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        out.push((
            abbreviate_home(&parent.to_string_lossy()),
            parent.to_path_buf(),
            true,
        ));
    }
    if let Some(name) = path.file_name() {
        out.push((
            name.to_string_lossy().into_owned(),
            path.to_path_buf(),
            false,
        ));
    }
    out
}

/// Icon name for an LSP SymbolKind (1..=26) in the breadcrumb symbol chain.
fn symbol_icon(kind: i64) -> &'static str {
    match kind {
        1 => "file",
        2..=4 => "package",
        5 | 10 | 11 | 23 => "layers",
        6 | 9 | 12 => "code",
        7 | 8 | 13 | 14 | 22 => "symbol-variable",
        _ => "tag",
    }
}

/// Subtle 2×3 dot drag grip shown on the left of a merged pane-header +
/// breadcrumb bar so the drag handle stays visually distinct from clickable
/// breadcrumb segments.
fn drag_grip(p: &impulse_kit::chrome::ChromePalette) -> AnyElement {
    let dot = || {
        div()
            .size(px(2.))
            .rounded_full()
            .bg(hsla(p.text_tertiary.opacity(0.75)))
    };
    let col = || {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(dot())
            .child(dot())
            .child(dot())
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .pr(px(3.))
        .child(col())
        .child(col())
        .into_any_element()
}

/// Build a sibling-files `MenuSpec` for `dir`, lazily called when a breadcrumb
/// path segment is clicked.
fn directory_menu(
    dir: &Path,
    highlight: Option<&Path>,
    show_hidden: bool,
    workbench: gpui_kit::WeakEntity<Workbench>,
    depth: usize,
) -> MenuSpec {
    let entries = crate::workspace::list_dir(dir, show_hidden);
    if entries.is_empty() {
        return MenuSpec::new().item_enabled("(empty)", false, |_, _| {});
    }
    let mut menu = MenuSpec::new();
    for (name, is_dir) in entries.into_iter().take(MAX_BREADCRUMB_ENTRIES) {
        let entry_path = dir.join(&name);
        let checked = highlight.is_some_and(|h| h == entry_path || h.starts_with(&entry_path));
        if is_dir {
            if depth == 0 {
                let sub = directory_menu(
                    &entry_path,
                    highlight,
                    show_hidden,
                    workbench.clone(),
                    depth + 1,
                );
                menu = menu.submenu(format!("{name}/"), sub);
            } else {
                menu = menu.item_enabled(format!("{name}/"), false, |_, _| {});
            }
        } else {
            let wb = workbench.clone();
            menu = menu.item_checked(name, checked, move |window, cx| {
                let _ = wb.update(cx, |w, cx| w.open_file(&entry_path, window, cx));
            });
        }
    }
    menu
}

/// A divider being dragged.
#[derive(Clone)]
pub struct DividerDrag {
    tab: u64,
    path: Vec<usize>,
    index: usize,
    axis: SplitAxis,
}

impl Workbench {
    /// The active tab's panes.
    pub(crate) fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Agent Activity over the tab, which keeps its panes, sizes and
        // focus for when it's closed.
        if let Some(Surface::AgentActivity(view)) = self.activity_surface() {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(view.clone())
                .into_any_element();
        }
        let Some(tab) = self.workspace().active_tab() else {
            return div().flex_1().into_any_element();
        };
        let body = match tab.zoomed.filter(|z| tab.panes.contains_key(z)) {
            Some(zoomed) => self.pane(tab, zoomed, false, window, cx),
            None => self.layout_node(tab, &tab.layout, Vec::new(), window, cx),
        };
        let unfitted = self.unfitted_terminals(cx);
        let content_size = self.content_size.clone();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .bg(hsla(self.palette.hairline))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        content_size.set(Some(bounds.size));
                        fit_terminals(bounds, unfitted, window, cx);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(body)
            .into_any_element()
    }

    /// The terminals of every tab, shown or not, whose grids were never
    /// sized to their panes, with the layouts that place them.
    fn unfitted_terminals(&self, cx: &App) -> Vec<UnfittedTab> {
        let mut tabs = Vec::new();
        for tab in self.workspaces.iter().flat_map(|w| &w.tabs) {
            let terminals: Vec<_> = tab
                .panes
                .iter()
                .filter_map(|(id, surface)| match surface {
                    Surface::Terminal(t) if !t.read(cx).fitted => Some((*id, t.clone())),
                    _ => None,
                })
                .collect();
            if !terminals.is_empty() {
                tabs.push(UnfittedTab {
                    layout: tab.layout.clone(),
                    zoomed: tab.zoomed,
                    terminals,
                });
            }
        }
        tabs
    }

    fn layout_node(
        &self,
        tab: &Tab,
        node: &LayoutTree<PaneId>,
        path: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            LayoutTree::Leaf(id) => self.pane(tab, *id, tab.is_split(), window, cx),
            LayoutTree::Split {
                axis,
                children,
                ratios,
            } => {
                let horizontal = *axis == SplitAxis::Horizontal;
                let bounds = self.split_bounds.clone();
                let key = (tab.id, path.clone());
                let mut row = div()
                    .flex()
                    .size_full()
                    .relative()
                    .when(horizontal, |d| d.flex_row())
                    .when(!horizontal, |d| d.flex_col())
                    .child(
                        canvas(
                            move |b, _, _| {
                                bounds.borrow_mut().insert(key, b);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    );
                for (index, (child, ratio)) in children.iter().zip(ratios).enumerate() {
                    if index > 0 {
                        row = row.child(self.divider(tab.id, path.clone(), index - 1, *axis, cx));
                    }
                    let mut child_path = path.clone();
                    child_path.push(index);
                    row = row.child(
                        div()
                            .flex()
                            .flex_basis(relative(*ratio as f32))
                            .flex_grow(0.)
                            .flex_shrink(1.)
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.layout_node(tab, child, child_path, window, cx)),
                    );
                }
                row.into_any_element()
            }
        }
    }

    /// The hairline between two panes; dragging moves it, a double-click
    /// evens out its split.
    fn divider(
        &self,
        tab: u64,
        path: Vec<usize>,
        index: usize,
        axis: SplitAxis,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let horizontal = axis == SplitAxis::Horizontal;
        let dragging = self
            .drag
            .as_ref()
            .is_some_and(|d| d.tab == tab && d.index == index && d.axis == axis && d.path == path);
        let group_name: SharedString = format!("divider-{tab}-{path:?}-{index}").into();
        let bar_offset = DIVIDER_GRIP / 2. - 1.;
        let accent = hsla(self.palette.accent.opacity(0.8));
        let drag = DividerDrag {
            tab,
            path,
            index,
            axis,
        };
        let accent_bar = div()
            .absolute()
            .when(horizontal, |d| {
                d.top_0().bottom_0().left(px(bar_offset)).w(px(2.))
            })
            .when(!horizontal, |d| {
                d.left_0().right_0().top(px(bar_offset)).h(px(2.))
            })
            .bg(accent)
            .when(!dragging, |d| {
                d.invisible()
                    .group_hover(group_name.clone(), |s| s.visible())
            });
        div()
            .flex_none()
            .relative()
            .when(horizontal, |d| d.w(px(GAP)).h_full())
            .when(!horizontal, |d| d.h(px(GAP)).w_full())
            .child(
                // A wider grip than the line itself, drawn last so its 3 over
                // the next pane beat that pane's cursor and press, as the
                // sidebar's edge does. Not occluding: the drag follows the
                // root's mouse moves, which a grip under the pointer would
                // hide.
                deferred(
                    div()
                        .id(gpui_kit::ElementId::Name(group_name.clone()))
                        .group(group_name)
                        .absolute()
                        .when(horizontal, |d| {
                            d.top_0()
                                .bottom_0()
                                .left(px(-3.))
                                .w(px(DIVIDER_GRIP))
                                .cursor_col_resize()
                        })
                        .when(!horizontal, |d| {
                            d.left_0()
                                .right_0()
                                .top(px(-3.))
                                .h(px(DIVIDER_GRIP))
                                .cursor_row_resize()
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |workbench, e: &gpui_kit::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if e.click_count >= 2 {
                                    workbench.even_out(drag.tab, &drag.path, cx);
                                } else {
                                    workbench.drag = Some(drag.clone());
                                    cx.notify();
                                }
                            }),
                        )
                        .child(accent_bar),
                )
                .with_priority(1),
            )
            .into_any_element()
    }

    /// One pane: optional 24pt header/breadcrumb bar as a sibling above the
    /// cached surface view, dimmed when another pane of the split has focus,
    /// with the 2pt accent bar when focused and translucent drop-zone overlays
    /// while another pane header is dragged over it.
    fn pane(
        &self,
        tab: &Tab,
        id: PaneId,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(surface) = tab.panes.get(&id) else {
            return div().into_any_element();
        };
        let focused = tab.focused == id;
        let p = &self.palette;
        let dim = if p.is_light { 0.28 } else { 0.34 };
        let tab_id = tab.id;
        let has_ports = !self.workspace().ports.is_empty();
        let is_terminal = matches!(surface, Surface::Terminal(_));
        let pane_header_setting = SettingsStore::get(cx).pane_headers.as_str();
        let show_pane_header =
            should_show_pane_header(pane_header_setting, tab.panes.len(), is_terminal, has_ports);
        let show_split_chrome = tab.is_split() || pane_header_setting == "always";
        let show_breadcrumbs =
            matches!(surface, Surface::Editor(_)) && SettingsStore::get(cx).editor_breadcrumbs;
        let header = self.pane_header(
            tab,
            id,
            surface,
            show_pane_header,
            show_split_chrome,
            show_breadcrumbs,
            focused,
            cx,
        );
        // Kept as drawn, and so is a terminal's grid inside it: output in
        // one terminal, or typing in one editor, redraws that pane, not
        // every pane. So each view notifies for everything it shows; an
        // image's loads while it's drawn.
        fn fill<V: gpui_kit::Render>(
            view: &gpui_kit::Entity<V>,
            window: &Window,
            cx: &gpui_kit::App,
        ) -> AnyElement {
            kept(
                view,
                gpui_kit::StyleRefinement::default().size_full(),
                window,
                cx,
            )
        }
        let body: AnyElement = match surface {
            Surface::Terminal(t) => t.clone().into_any_element(),
            Surface::Editor(e) => self.editor_pane(e, window, cx),
            Surface::Review(r) => fill(r, window, cx),
            Surface::History(h) => fill(h, window, cx),
            Surface::Image(i) => i.clone().into_any_element(),
            Surface::Settings(s) => fill(s, window, cx),
            Surface::Keybindings(k) => fill(k, window, cx),
            Surface::TaskFinish(f) => fill(f, window, cx),
            Surface::Problems(p) => fill(p, window, cx),
            Surface::ProjectSetup(s) => fill(s, window, cx),
            // It keeps its parts as drawn itself, with the working rings
            // and the scrollbar beside them.
            Surface::AgentActivity(a) => a.clone().into_any_element(),
        };
        let dragging_self = dragging_pane_id(cx) == Some((tab_id, id));
        let drop_overlay = self
            .pane_drop
            .filter(|(t, target, _)| *t == tab_id && *target == id && cx.has_active_drag())
            .map(|(_, _, zone)| self.drop_zone_overlay(zone));
        // Clipped: on the Mac a scroll's bounce moves the content past its
        // edges, over the tab strip.
        div()
            .id(("pane", id))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(hsla(p.content))
            .when(dragging_self, |d| d.opacity(0.45))
            .on_any_mouse_down(cx.listener(move |workbench, _, _, cx| {
                workbench.note_pane_focus(tab_id, id, cx);
            }))
            .on_drag_move(cx.listener(
                move |workbench, event: &DragMoveEvent<DraggedPane>, _, cx| {
                    workbench.pane_drag_move(tab_id, id, event, cx);
                },
            ))
            .on_drop(
                cx.listener(move |workbench, dragged: &DraggedPane, window, cx| {
                    workbench.pane_drop_on(tab_id, id, dragged, window, cx);
                }),
            )
            .children(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body)
                    .when(split && !focused, |d| {
                        d.child(div().absolute().inset_0().bg(hsla(p.chrome.opacity(dim))))
                    }),
            )
            .when(split && focused, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(hsla(p.accent)),
                )
            })
            .children(drop_overlay)
            .into_any_element()
    }

    /// The translucent accent overlay highlighting where a dragged pane will land.
    fn drop_zone_overlay(&self, zone: PaneDropZone) -> AnyElement {
        let p = &self.palette;
        let fill = hsla(p.accent.opacity(0.20));
        let border = hsla(p.accent.opacity(0.75));
        let badge = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(metrics::RADIUS_SMALL))
            .bg(hsla(p.overlay.opacity(0.95)))
            .border_1()
            .border_color(border)
            .shadow_md()
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(p.text))
            .whitespace_nowrap()
            .child(drop_zone_label(zone));
        let mut rect = div()
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .bg(fill)
            .border_2()
            .border_color(border)
            .child(badge);
        rect = match zone {
            PaneDropZone::Center => rect.inset(px(4.)),
            PaneDropZone::Edge(PaneDirection::Left) => rect
                .top(px(4.))
                .bottom(px(4.))
                .left(px(4.))
                .w(relative(0.5)),
            PaneDropZone::Edge(PaneDirection::Right) => rect
                .top(px(4.))
                .bottom(px(4.))
                .right(px(4.))
                .w(relative(0.5)),
            PaneDropZone::Edge(PaneDirection::Up) => {
                rect.top(px(4.)).left(px(4.)).right(px(4.)).h(relative(0.5))
            }
            PaneDropZone::Edge(PaneDirection::Down) => rect
                .bottom(px(4.))
                .left(px(4.))
                .right(px(4.))
                .h(relative(0.5)),
        };
        div().absolute().inset_0().child(rect).into_any_element()
    }

    /// Build a live visual snapshot of the pane header being dragged.
    fn build_pane_drag_preview(&self, dragged: &DraggedPane, cx: &App) -> PaneDragPreview {
        let ws = self.workspace();
        let Some(surface) = ws
            .tabs
            .iter()
            .find(|t| t.id == dragged.tab_id)
            .and_then(|t| t.panes.get(&dragged.pane_id))
        else {
            return PaneDragPreview::fallback(dragged.title.clone());
        };
        let p = self.palette.clone();
        let ws_root = &ws.root;

        if let Surface::Terminal(t) = surface {
            let view = t.read(cx);
            let cwd = terminal_header_cwd(&view.cwd, ws_root);
            let mono = crate::fonts::family(&SettingsStore::get(cx).terminal_font_family);
            let icon = if let Some(state) = view.agent.state() {
                PanePreviewIcon::Agent(state)
            } else {
                PanePreviewIcon::Glyph {
                    name: if view.takes_grid() {
                        "square-terminal"
                    } else {
                        "terminal"
                    },
                    color: p.text_secondary,
                }
            };
            let agent_badge = match (&view.agent.agent, view.agent.state()) {
                (Some(agent), Some(state)) => Some((
                    format!(
                        "{} · {}",
                        agent.display_name,
                        crate::agent_views::state_label(state)
                    ),
                    view.agent.needs_attention,
                )),
                _ => None,
            };
            return PaneDragPreview {
                palette: Some(p),
                icon,
                primary: ws.name(),
                subtitle: (!cwd.is_empty()).then_some(cwd),
                subtitle_is_terminal_cwd: true,
                mono_family: Some(mono),
                dirty: false,
                agent_badge,
            };
        }

        let icon = match surface.file_icon(cx) {
            Some(path) => PanePreviewIcon::FileImage(path),
            None => PanePreviewIcon::Glyph {
                name: surface.icon(),
                color: p.text_secondary,
            },
        };
        let dirty = surface.is_dirty(cx);

        let (primary, subtitle) = match surface {
            Surface::Editor(e) => {
                let ed = e.read(cx);
                if ed.untitled.is_some() || ed.path.as_os_str().is_empty() {
                    (ed.title.clone(), None)
                } else {
                    let rel = workspace_relative_path(&ed.path, ws_root);
                    let primary = ed
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| ed.title.clone());
                    let parent = Path::new(&rel)
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.to_string_lossy().into_owned());
                    (primary, parent)
                }
            }
            Surface::Settings(_) => ("Settings".into(), None),
            Surface::Keybindings(_) => ("Keyboard Shortcuts".into(), None),
            Surface::Problems(_) => ("Problems".into(), None),
            Surface::ProjectSetup(_) => ("Project Setup".into(), None),
            Surface::AgentActivity(_) => ("Agent Activity".into(), None),
            _ => (surface.name(cx), None),
        };

        PaneDragPreview {
            palette: Some(p),
            icon,
            primary,
            subtitle,
            subtitle_is_terminal_cwd: false,
            mono_family: None,
            dirty,
            agent_badge: None,
        }
    }

    /// Live running-app pill (`• App :PORT ↗`) for the workspace's primary
    /// listening port; clicking opens `http://localhost:<port>` in the browser.
    fn app_port_pill(&self, pane_id: PaneId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ports = &self.workspace().ports;
        let primary = ports.first()?;
        let port = primary.port;
        let tip = app_port_tooltip(ports)?;
        let p = &self.palette;
        let mono = crate::fonts::family(&SettingsStore::get(cx).terminal_font_family);
        let hairline_strong = hsla(p.hairline_strong);
        Some(
            div()
                .id(("pane-app-port", pane_id))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(metrics::RADIUS_SMALL))
                .bg(hsla(p.raised))
                .border_1()
                .border_color(hsla(p.hairline))
                .hover(move |s| s.border_color(hairline_strong))
                .cursor_pointer()
                .font_family(mono)
                .font_features(tabular_nums())
                .text_size(px(12.))
                .line_height(px(14.))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    crate::links::open(
                        &format!("http://localhost:{port}"),
                        "Running app",
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(hsla(p.success)),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.success))
                        .child(format!("App :{port}")),
                )
                .child(icon("external-link", 12., p.text_secondary))
                .into_any_element(),
        )
    }

    /// Compact 24×24px split-right button (`columns-2`, 14px) with live
    /// shortcut tooltip, splitting this pane to the right.
    fn split_right_button(
        &self,
        tab_id: u64,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let tip = with_shortcut("Split Right", "split_right", cx);
        let hover_bg = hsla(p.hover);
        let hover_text = hsla(p.text);
        let group: SharedString = format!("pane-split-right-btn-{pane_id}").into();
        div()
            .id(("pane-split-right", pane_id))
            .group(group.clone())
            .role(gpui_kit::Role::Button)
            .aria_label(tip.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(20.))
            .rounded(px(metrics::RADIUS_SMALL))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |w, _, window, cx| {
                cx.stop_propagation();
                w.note_pane_focus(tab_id, pane_id, cx);
                w.run_command("split_right", window, cx);
            }))
            .child(
                svg()
                    .path("icons/columns-2.svg")
                    .size(px(12.))
                    .flex_none()
                    .text_color(hsla(p.text_secondary))
                    .group_hover(group, move |s| s.text_color(hover_text)),
            )
            .into_any_element()
    }

    /// Reusable right-side cluster for pane headers / breadcrumb bars:
    /// live `• App :PORT ↗` pill (when listening ports exist) + `24×24px`
    /// split-right button (for Editor and Terminal panes).
    fn pane_header_right_cluster(
        &self,
        tab_id: u64,
        pane_id: PaneId,
        include_split_right: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let port_pill = self.app_port_pill(pane_id, cx);
        let split_btn = include_split_right.then(|| self.split_right_button(tab_id, pane_id, cx));
        if port_pill.is_none() && split_btn.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .children(port_pill)
                .children(split_btn)
                .into_any_element(),
        )
    }

    /// The single 28pt header bar above a pane: either a standalone pane header,
    /// a workspace-scoped terminal header, a standalone editor breadcrumb bar,
    /// or merged cleanly into one row.
    #[allow(clippy::too_many_arguments)]
    fn pane_header(
        &self,
        tab: &Tab,
        id: PaneId,
        surface: &Surface,
        show_pane_header: bool,
        show_split_chrome: bool,
        show_breadcrumbs: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !show_pane_header && !show_breadcrumbs {
            return None;
        }
        let p = &self.palette;
        let tab_id = tab.id;
        let ws_root = &self.workspace().root;
        let is_editor_or_terminal = matches!(surface, Surface::Editor(_) | Surface::Terminal(_));
        let show_pane_actions = show_pane_header && show_split_chrome;
        let drag_enabled = should_enable_pane_drag(show_pane_header, tab.is_split());
        let group_name: Option<SharedString> =
            show_pane_actions.then(|| format!("pane-hdr-{tab_id}-{id}").into());

        let left = match surface {
            Surface::Editor(editor) if show_breadcrumbs => {
                self.editor_breadcrumbs_left(tab_id, id, editor, ws_root, focused, cx)
            }
            _ => self.surface_header_left(surface, ws_root, focused, cx),
        };

        let editor_actions = match surface {
            Surface::Editor(editor) if show_breadcrumbs => {
                Some(self.editor_breadcrumbs_right(tab_id, id, editor, ws_root, cx))
            }
            _ => None,
        };

        let right_cluster = self.pane_header_right_cluster(tab_id, id, is_editor_or_terminal, cx);

        let has_leading_actions = editor_actions.is_some() || right_cluster.is_some();
        let pane_actions = group_name.as_ref().map(|group_name| {
            let group_for_hover = group_name.clone();
            let zoomed = tab.zoomed == Some(id);
            let is_split = tab.is_split();
            let header_btn = |btn_id: (&'static str, u64),
                              glyph: &'static str,
                              tip: &'static str,
                              active: bool| {
                div()
                    .id(btn_id)
                    .role(gpui_kit::Role::Button)
                    .aria_label(tip)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .when(active, |d| d.bg(hsla(p.raised)))
                    .hover(|s| s.bg(hsla(p.hover)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon(
                        glyph,
                        12.,
                        if active { p.accent } else { p.text_secondary },
                    ))
            };
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .when(!focused, |d| {
                    d.invisible().group_hover(group_for_hover, |s| s.visible())
                })
                .when(has_leading_actions, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w(px(1.))
                            .h(px(12.))
                            .mx(px(2.))
                            .bg(hsla(p.hairline_strong)),
                    )
                })
                .when(is_split, |d| {
                    d.child(
                        header_btn(
                            ("pane-zoom", id),
                            if zoomed { "minimize-2" } else { "maximize-2" },
                            if zoomed { "Unzoom Pane" } else { "Zoom Pane" },
                            zoomed,
                        )
                        .on_click(cx.listener(move |w, _, _, cx| {
                            cx.stop_propagation();
                            w.toggle_zoom_pane(tab_id, id, cx);
                        })),
                    )
                })
                // Non-editor/non-terminal surfaces keep Split Right here so
                // Editor and Terminal never duplicate the columns-2 button.
                .when(!is_editor_or_terminal, |d| {
                    d.child(
                        header_btn(("pane-split-r", id), "columns-2", "Split Right", false)
                            .on_click(cx.listener(move |w, _, window, cx| {
                                cx.stop_propagation();
                                w.split_pane(tab_id, id, SplitAxis::Horizontal, window, cx);
                            })),
                    )
                })
                .child(
                    header_btn(("pane-split-d", id), "rows-2", "Split Down", false).on_click(
                        cx.listener(move |w, _, window, cx| {
                            cx.stop_propagation();
                            w.split_pane(tab_id, id, SplitAxis::Vertical, window, cx);
                        }),
                    ),
                )
                .child(
                    header_btn(("pane-close", id), "x", "Close Pane", false).on_click(cx.listener(
                        move |w, _, window, cx| {
                            cx.stop_propagation();
                            w.close_pane(tab_id, id, window, cx);
                        },
                    )),
                )
        });

        let mut bar = div()
            .id(("pane-header", id))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(PANE_HEADER_HEIGHT))
            .px(px(10.))
            .bg(hsla(p.panel.opacity(0.40)))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(12.))
            .text_color(hsla(if focused { p.text } else { p.text_secondary }));

        if let Some(group_name) = group_name {
            bar = bar.group(group_name);
        }

        if drag_enabled {
            let drag_title = surface.name(cx);
            let workbench = cx.entity().downgrade();
            bar = bar.cursor_grab().on_drag(
                DraggedPane {
                    tab_id,
                    pane_id: id,
                    title: drag_title,
                },
                move |dragged, _, _, cx| spawn_pane_drag_preview(&workbench, dragged, cx),
            );
        }

        Some(
            bar.when(drag_enabled && show_breadcrumbs, |d| d.child(drag_grip(p)))
                .child(left)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .children(editor_actions)
                        .children(right_cluster)
                        .children(pane_actions),
                )
                .into_any_element(),
        )
    }

    /// Left side of a non-breadcrumb pane header: workspace-scoped path for
    /// terminals (`<workspace_name> / <~/abbreviated/cwd>`), or surface icon,
    /// concise title, and dirty indicator for other surfaces.
    fn surface_header_left(
        &self,
        surface: &Surface,
        ws_root: &Path,
        focused: bool,
        cx: &App,
    ) -> AnyElement {
        let p = &self.palette;
        let title_color = if focused { p.text } else { p.text_secondary };
        let icon_color = if focused {
            p.text_secondary
        } else {
            p.text_tertiary
        };

        if let Surface::Terminal(t) = surface {
            let view = t.read(cx);
            let workspace_name = self.workspace().name();
            let cwd = terminal_header_cwd(&view.cwd, ws_root);
            let mono = crate::fonts::family(&SettingsStore::get(cx).terminal_font_family);
            let attention = view.agent.needs_attention;
            let agent_meta = match (&view.agent.agent, view.agent.state()) {
                (Some(agent), Some(state)) => Some((
                    agent.display_name.clone(),
                    crate::agent_views::state_label(state),
                )),
                _ => None,
            };
            let leading_icon: AnyElement = if let Some(state) = view.agent.state() {
                crate::agent_views::agent_glyph(state, 12., p)
            } else {
                let glyph = if view.takes_grid() {
                    "square-terminal"
                } else {
                    "terminal"
                };
                icon(glyph, 12., icon_color).into_any_element()
            };
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_shrink(1.)
                        .min_w_0()
                        .items_center()
                        .gap(px(6.))
                        .overflow_hidden()
                        .child(leading_icon)
                        .child(
                            div()
                                .flex_shrink(1.)
                                .min_w(px(48.))
                                .max_w(px(160.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(title_color))
                                .child(workspace_name),
                        )
                        .when(!cwd.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(mono.clone())
                                    .text_size(px(12.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child("/"),
                            )
                            .child(
                                div()
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis_middle()
                                    .font_family(mono)
                                    .text_size(px(12.))
                                    .text_color(hsla(p.text_tertiary))
                                    .child(cwd),
                            )
                        }),
                )
                .when_some(agent_meta, |d, (agent_name, state_label)| {
                    d.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .rounded(px(metrics::RADIUS_SMALL))
                            .bg(hsla(p.raised))
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(if attention {
                                p.attention
                            } else {
                                p.text_secondary
                            }))
                            .child(format!("{agent_name} · {state_label}")),
                    )
                })
                .when(attention, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(hsla(p.attention)),
                    )
                })
                .into_any_element();
        }

        let dirty = surface.is_dirty(cx);
        let leading_icon: AnyElement = match surface.file_icon(cx) {
            Some(path) => gpui_kit::img(path)
                .size(px(13.))
                .flex_none()
                .into_any_element(),
            None => icon(surface.icon(), 12., icon_color).into_any_element(),
        };

        let primary: SharedString = match surface {
            Surface::Editor(e) => {
                let ed = e.read(cx);
                let label = if ed.untitled.is_some() || ed.path.as_os_str().is_empty() {
                    ed.title.clone()
                } else {
                    workspace_relative_path(&ed.path, ws_root)
                };
                label.into()
            }
            Surface::Settings(_) => "Settings".into(),
            Surface::Keybindings(_) => "Keyboard Shortcuts".into(),
            Surface::Problems(_) => "Problems".into(),
            Surface::ProjectSetup(_) => "Project Setup".into(),
            Surface::AgentActivity(_) => "Agent Activity".into(),
            _ => surface.name(cx).into(),
        };

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(5.))
            .overflow_hidden()
            .child(leading_icon)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .text_size(px(12.))
                    .font_weight(if focused {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(hsla(title_color))
                    .child(primary),
            )
            .when(dirty, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(5.))
                        .rounded_full()
                        .bg(hsla(p.accent)),
                )
            })
            .into_any_element()
    }

    /// Left side of the editor breadcrumb bar: clickable workspace-relative
    /// path segments, contextual `Modified` / `Line N` status badges, and the
    /// enclosing LSP symbol chain.
    fn editor_breadcrumbs_left(
        &self,
        tab_id: u64,
        pane_id: PaneId,
        editor: &Entity<EditorTab>,
        ws_root: &Path,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let ed = editor.read(cx);
        let path = ed.path.clone();
        let dirty = ed.dirty;
        let title = ed.title.clone();
        let is_modified =
            dirty || file_has_git_modifications(&path, ws_root, ed.git.root.as_deref(), cx);
        let cursor_line = ed.cursor(cx).0;
        let navigated_line = crate::editor_diff::navigated_line(ed.state.entity_id(), cursor_line);
        let has_active_find_match = ed
            .find
            .as_ref()
            .is_some_and(|f| !f.query.text.is_empty() && f.stats.total > 0);
        let has_active_peek = ed.peek.is_some() || ed.git.peek.is_some();
        let line_badge = editor_line_badge(
            cursor_line,
            navigated_line,
            has_active_find_match,
            has_active_peek,
        );
        let file_icon = path
            .file_name()
            .map(|n| crate::file_icons::icon_path(&n.to_string_lossy(), false, false));
        let chain: Vec<(String, i64, usize, usize, usize, Vec<String>)> = ed
            .enclosing_chain()
            .into_iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.kind,
                    s.line,
                    s.column,
                    s.depth,
                    s.container.clone(),
                )
            })
            .collect();
        let segments = path_segments(&path, ws_root);
        let show_hidden = SettingsStore::get(cx).sidebar_show_hidden;
        let workbench = cx.entity().downgrade();

        let status_badges = |mut d: gpui_kit::Div| {
            if is_modified {
                d = d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .ml(px(4.))
                        .h(px(18.))
                        .px(px(6.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .bg(hsla(p.raised))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.warning))
                        .child("Modified"),
                );
            }
            if let Some(line_num) = line_badge {
                d = d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .ml(px(4.))
                        .h(px(18.))
                        .px(px(6.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .bg(hsla(p.raised))
                        .font_features(tabular_nums())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.accent))
                        .child(format!("Line {line_num}")),
                );
            }
            d
        };

        let mut row = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(2.))
            .overflow_hidden();

        if segments.is_empty() {
            row = row.child(icon("file-code", 12., p.text_secondary)).child(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(if focused { p.text } else { p.text_secondary }))
                    .child(title),
            );
            row = status_badges(row);
            return row.into_any_element();
        }

        let (collapsed_dirs, visible_dirs, file_segment) = split_breadcrumb_segments(segments);
        let has_dirs = !collapsed_dirs.is_empty() || !visible_dirs.is_empty();

        if has_dirs {
            let mut dir_row = div()
                .flex()
                .flex_shrink(4.)
                .min_w_0()
                .items_center()
                .gap(px(2.))
                .overflow_hidden();

            if !collapsed_dirs.is_empty() {
                let collapsed_tip = collapsed_dirs
                    .iter()
                    .map(|(label, _)| label.as_str())
                    .collect::<Vec<_>>()
                    .join("/");
                let highlight = path.clone();
                let wb = workbench.clone();
                let btn_id: SharedString = format!("bc-collapsed-{tab_id}-{pane_id}").into();
                let ellipsis_btn = Button::new(btn_id)
                    .ghost()
                    .compact()
                    .xsmall()
                    .h(px(20.))
                    .px(px(4.))
                    .text_size(px(12.))
                    .text_color(hsla(p.text_tertiary))
                    .tooltip(collapsed_tip)
                    .label("\u{2026}");
                dir_row = dir_row.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(ellipsis_btn.dropdown(move |_, _| {
                            let mut menu = MenuSpec::new();
                            for (label, dir_path) in &collapsed_dirs {
                                let sub = directory_menu(
                                    dir_path,
                                    Some(&highlight),
                                    show_hidden,
                                    wb.clone(),
                                    1,
                                );
                                menu = menu.submenu(format!("{label}/"), sub);
                            }
                            menu
                        })),
                );
                if !visible_dirs.is_empty() {
                    dir_row = dir_row.child(icon("chevron-right", 10., p.text_tertiary));
                }
            }

            for (dir_idx, (label, seg_path)) in visible_dirs.into_iter().enumerate() {
                if dir_idx > 0 {
                    dir_row = dir_row.child(icon("chevron-right", 10., p.text_tertiary));
                }
                let highlight = path.clone();
                let wb = workbench.clone();
                let btn_id: SharedString = format!("bc-dir-{tab_id}-{pane_id}-{dir_idx}").into();
                let button = Button::new(btn_id)
                    .ghost()
                    .compact()
                    .xsmall()
                    .h(px(20.))
                    .px(px(4.))
                    .max_w(px(120.))
                    .text_size(px(12.))
                    .text_color(hsla(p.text_secondary))
                    .label(label);
                dir_row = dir_row.child(
                    div()
                        .flex()
                        .flex_shrink(1.)
                        .min_w_0()
                        .items_center()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(button.dropdown(move |_, _| {
                            directory_menu(&seg_path, Some(&highlight), show_hidden, wb.clone(), 0)
                        })),
                );
            }

            if file_segment.is_some() {
                dir_row = dir_row.child(icon("chevron-right", 10., p.text_tertiary));
            }
            row = row.child(dir_row);
        }

        if let Some((label, seg_path)) = file_segment {
            let menu_dir = seg_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| ws_root.to_path_buf());
            let highlight = path.clone();
            let wb = workbench.clone();
            let btn_id: SharedString = format!("bc-file-{tab_id}-{pane_id}").into();
            let mut button = Button::new(btn_id)
                .ghost()
                .compact()
                .xsmall()
                .h(px(20.))
                .px(px(4.))
                .text_size(px(12.))
                .text_color(hsla(if focused { p.text } else { p.text_secondary }))
                .label(label);
            if let Some(ref fi) = file_icon {
                button = button.icon(gpui_kit::component::Icon::empty().path(fi.clone()));
            }
            let seg = div()
                .flex()
                .flex_shrink(1.)
                .min_w(px(64.))
                .items_center()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(button.dropdown(move |_, _| {
                    directory_menu(&menu_dir, Some(&highlight), show_hidden, wb.clone(), 0)
                }));
            row = row.child(seg);
        }

        row = status_badges(row);

        if !chain.is_empty() {
            let mut sym_row = div()
                .flex()
                .flex_shrink(4.)
                .min_w_0()
                .items_center()
                .gap(px(2.))
                .overflow_hidden();
            for (sym_idx, (name, kind, line, col, depth, container)) in
                chain.into_iter().enumerate()
            {
                sym_row = sym_row.child(icon("chevron-right", 10., p.text_tertiary));
                let editor_weak = editor.downgrade();
                let sym_name_for_match = name.clone();
                let sym_container = container.clone();
                let btn_id: SharedString = format!("bc-sym-{tab_id}-{pane_id}-{sym_idx}").into();
                let sym_icon_path = format!("icons/{}.svg", symbol_icon(kind));
                let sym_button = Button::new(btn_id)
                    .ghost()
                    .compact()
                    .xsmall()
                    .h(px(18.))
                    .px(px(4.))
                    .max_w(px(140.))
                    .text_size(px(11.5))
                    .text_color(hsla(if focused { p.text } else { p.text_secondary }))
                    .icon(gpui_kit::component::Icon::empty().path(sym_icon_path))
                    .label(name)
                    .dropdown(move |_, cx| {
                        let mut menu = MenuSpec::new();
                        let Some(ed_entity) = editor_weak.upgrade() else {
                            return menu;
                        };
                        let siblings: Vec<(String, usize, usize, bool)> = {
                            let ed = ed_entity.read(cx);
                            let target = impulse_kit::document_symbols::OutlineSymbol {
                                name: sym_name_for_match.clone(),
                                detail: None,
                                kind,
                                line,
                                column: col,
                                range_start_line: None,
                                range_start_column: None,
                                end_line: None,
                                end_column: None,
                                depth,
                                container: sym_container.clone(),
                            };
                            impulse_kit::document_symbols::siblings_at(&ed.symbols, &target)
                                .into_iter()
                                .map(|s| {
                                    let active = s.name == sym_name_for_match
                                        && s.line == line
                                        && s.column == col;
                                    (s.name.clone(), s.line, s.column, active)
                                })
                                .collect()
                        };
                        if siblings.is_empty() {
                            return menu.item_enabled("No symbols", false, |_, _| {});
                        }
                        for (sib_name, sib_line, sib_col, active) in siblings {
                            let ed_weak = editor_weak.clone();
                            menu = menu.item_checked(sib_name, active, move |window, cx| {
                                let _ = ed_weak.update(cx, |e, cx| {
                                    e.go_to(
                                        Position::new(
                                            sib_line.saturating_sub(1) as u32,
                                            sib_col.saturating_sub(1) as u32,
                                        ),
                                        window,
                                        cx,
                                    );
                                    e.focus(window, cx);
                                });
                            });
                        }
                        menu
                    });
                sym_row = sym_row.child(
                    div()
                        .flex()
                        .flex_shrink(1.)
                        .min_w_0()
                        .items_center()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(sym_button),
                );
            }
            row = row.child(sym_row);
        }

        row.into_any_element()
    }

    /// Right-side file actions of the editor breadcrumb bar: Diff View toggle,
    /// Markdown/SVG Preview toggle (for previewable files), and Copy Relative Path.
    fn editor_breadcrumbs_right(
        &self,
        _tab_id: u64,
        pane_id: PaneId,
        editor: &Entity<EditorTab>,
        ws_root: &Path,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let ed = editor.read(cx);
        let diff_open = ed.is_diff_open();
        let previewable = ed.is_previewable();
        let preview_open = ed.preview.is_some();
        let has_path = !ed.path.as_os_str().is_empty();
        let rel_path = workspace_relative_path(&ed.path, ws_root);

        let action_btn =
            |btn_id: (&'static str, u64), glyph: &'static str, tip: &'static str, active: bool| {
                div()
                    .id(btn_id)
                    .role(gpui_kit::Role::Button)
                    .aria_label(tip)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .when(active, |d| d.bg(hsla(p.raised)))
                    .hover(|s| s.bg(hsla(p.hover)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon(
                        glyph,
                        12.,
                        if active { p.accent } else { p.text_secondary },
                    ))
            };

        let diff_editor = editor.clone();
        let preview_editor = editor.clone();
        let copy_path = rel_path.clone();

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .when(has_path, |d| {
                d.child(
                    action_btn(
                        ("bc-diff", pane_id),
                        "file-diff",
                        "Toggle Diff View",
                        diff_open,
                    )
                    .on_click(cx.listener(move |w, _, window, cx| {
                        cx.stop_propagation();
                        if let Err(message) =
                            diff_editor.update(cx, |e, cx| e.toggle_diff_view(window, cx))
                        {
                            w.set_notice(message, cx);
                        }
                    })),
                )
            })
            .when(previewable, |d| {
                d.child(
                    action_btn(
                        ("bc-preview", pane_id),
                        "eye",
                        "Toggle Preview",
                        preview_open,
                    )
                    .on_click(cx.listener(move |w, _, _, cx| {
                        cx.stop_propagation();
                        let result = preview_editor.update(cx, |e, cx| {
                            if e.preview.is_some() {
                                e.set_preview(None, cx);
                                Ok(())
                            } else {
                                e.toggle_preview(false, cx)
                            }
                        });
                        if let Err(message) = result {
                            w.set_notice(message, cx);
                        }
                    })),
                )
            })
            .when(has_path, |d| {
                d.child(
                    action_btn(("bc-copy", pane_id), "copy", "Copy Relative Path", false).on_click(
                        cx.listener(move |w, _, window, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                            w.toast(
                                crate::toasts::Toast::info(format!("Copied {copy_path}")),
                                window,
                                cx,
                            );
                        }),
                    ),
                )
            })
            .into_any_element()
    }

    /// Track the cursor while dragging a pane header over `target_pane`.
    fn pane_drag_move(
        &mut self,
        tab_id: u64,
        target_pane: PaneId,
        event: &DragMoveEvent<DraggedPane>,
        cx: &mut Context<Self>,
    ) {
        let dragged = event.drag(cx);
        if dragged.tab_id != tab_id || dragged.pane_id == target_pane {
            if self
                .pane_drop
                .is_some_and(|(t, p, _)| t == tab_id && p == target_pane)
            {
                self.pane_drop = None;
                cx.notify();
            }
            return;
        }
        let rect = LayoutRect::new(
            f64::from(f32::from(event.bounds.origin.x)),
            f64::from(f32::from(event.bounds.origin.y)),
            f64::from(f32::from(event.bounds.size.width)),
            f64::from(f32::from(event.bounds.size.height)),
        );
        let x = f64::from(f32::from(event.event.position.x));
        let y = f64::from(f32::from(event.event.position.y));
        let next = drop_zone(rect, x, y, DROP_EDGE_FRACTION).map(|z| (tab_id, target_pane, z));
        if next.is_some() {
            if self.pane_drop != next {
                self.pane_drop = next;
                cx.notify();
            }
        } else if self
            .pane_drop
            .is_some_and(|(t, p, _)| t == tab_id && p == target_pane)
        {
            self.pane_drop = None;
            cx.notify();
        }
    }

    /// Rearrange `dragged` onto `target_pane` when released.
    fn pane_drop_on(
        &mut self,
        tab_id: u64,
        target_pane: PaneId,
        dragged: &DraggedPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drop = self.pane_drop.take();
        take_dragging_pane();
        if dragged.tab_id != tab_id || dragged.pane_id == target_pane {
            cx.notify();
            return;
        }
        let zone = match drop {
            Some((t, p, z)) if t == tab_id && p == target_pane => z,
            _ => PaneDropZone::Center,
        };
        let Some(tab) = self
            .workspace_mut()
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
        else {
            cx.notify();
            return;
        };
        if !tab.panes.contains_key(&dragged.pane_id) || !tab.panes.contains_key(&target_pane) {
            cx.notify();
            return;
        }
        tab.layout = tab
            .layout
            .applying_drop(&dragged.pane_id, &target_pane, zone);
        tab.focused = dragged.pane_id;
        tab.zoomed = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Extract a pane from a split tab into a brand-new tab in the active
    /// workspace, preserving its live `Surface` entity without recreation.
    pub(crate) fn extract_pane_to_tab(
        &mut self,
        tab_id: u64,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_drop = None;
        take_dragging_pane();
        let surface = {
            let Some(tab) = self
                .workspace_mut()
                .tabs
                .iter_mut()
                .find(|t| t.id == tab_id)
            else {
                return;
            };
            if !tab.is_split() {
                return;
            }
            let Some(surface) = tab.panes.get(&pane_id).cloned() else {
                return;
            };
            tab.remove(pane_id);
            surface
        };
        let active = self.active;
        self.add_tab(active, surface, window, cx);
    }

    /// An editor, with its preview beside it or in its place. Each is a
    /// cached view of the pane's: GPUI draws whatever is inside a view that
    /// changed anew, so a preview inside the editor's would be drawn again
    /// at each blink of the caret.
    fn editor_pane(
        &self,
        editor: &Entity<EditorTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = || gpui_kit::StyleRefinement::default().size_full();
        match editor.read(cx).shown_preview() {
            None => kept(editor, fill(), window, cx),
            Some((preview, false)) => kept(&preview, fill(), window, cx),
            Some((preview, true)) => {
                let ratio = editor.read(cx).preview_ratio;
                let id = editor.entity_id();
                let bounds = self.preview_bounds.clone();
                let drag_editor = editor.clone();
                let dragging = self
                    .preview_drag
                    .as_ref()
                    .is_some_and(|e| e.entity_id() == id);
                let group_name: SharedString = format!("preview-divider-{id:?}").into();
                let bar_offset = DIVIDER_GRIP / 2. - 1.;
                let accent_bar = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(bar_offset))
                    .w(px(2.))
                    .bg(hsla(self.palette.accent.opacity(0.8)))
                    .when(!dragging, |d| {
                        d.invisible()
                            .group_hover(group_name.clone(), |s| s.visible())
                    });
                div()
                    .flex()
                    .relative()
                    .size_full()
                    .child(
                        canvas(
                            move |b, _, _| {
                                bounds.borrow_mut().insert(id, b);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(kept(
                        editor,
                        gpui_kit::StyleRefinement::default()
                            .flex_none()
                            .w(relative(ratio))
                            .h_full(),
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .relative()
                            .w(px(GAP))
                            .h_full()
                            .bg(hsla(self.palette.hairline))
                            .child(
                                deferred(
                                    div()
                                        .id(gpui_kit::ElementId::Name(group_name.clone()))
                                        .group(group_name)
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(px(-3.))
                                        .w(px(DIVIDER_GRIP))
                                        .cursor_col_resize()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |workbench,
                                                      e: &gpui_kit::MouseDownEvent,
                                                      _,
                                                      cx| {
                                                    cx.stop_propagation();
                                                    if e.click_count >= 2 {
                                                        drag_editor.update(cx, |tab, _| {
                                                            tab.set_preview_ratio(
                                                                EditorTab::PREVIEW_RATIO_DEFAULT,
                                                            );
                                                        });
                                                        cx.notify();
                                                    } else {
                                                        workbench.preview_drag =
                                                            Some(drag_editor.clone());
                                                        cx.notify();
                                                    }
                                                },
                                            ),
                                        )
                                        .child(accent_bar),
                                )
                                .with_priority(1),
                            ),
                    )
                    .child(kept(
                        &preview,
                        gpui_kit::StyleRefinement::default()
                            .flex_1()
                            .min_w_0()
                            .h_full(),
                        window,
                        cx,
                    ))
                    .into_any_element()
            }
        }
    }

    /// A click landed in pane `id` of tab `tab`.
    fn note_pane_focus(&mut self, tab: u64, id: PaneId, cx: &mut Context<Self>) {
        if let Some(t) = self.workspace_mut().tabs.iter_mut().find(|t| t.id == tab) {
            if t.focused != id {
                t.focused = id;
                cx.notify();
            }
        }
    }

    pub(crate) fn drag_divider(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_sidebar(event, cx) {
            return;
        }
        if self.drag_workspaces(event, window, cx) {
            return;
        }
        if self.drag_preview_divider(event, cx) {
            return;
        }
        let Some(drag) = self.drag.clone() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            cx.notify();
            return;
        }
        let Some(container) = self
            .split_bounds
            .borrow()
            .get(&(drag.tab, drag.path.clone()))
            .copied()
        else {
            return;
        };
        let Some(tab) = self
            .workspace_mut()
            .tabs
            .iter_mut()
            .find(|t| t.id == drag.tab)
        else {
            return;
        };
        let children = match tab.layout.node(&drag.path) {
            Some(LayoutTree::Split { children, .. }) => children.len(),
            _ => return,
        };
        let horizontal = drag.axis == SplitAxis::Horizontal;
        let (length, origin, at) = if horizontal {
            (container.size.width, container.origin.x, event.position.x)
        } else {
            (container.size.height, container.origin.y, event.position.y)
        };
        let available = (f32::from(length) - GAP * (children as f32 - 1.0)).max(1.0);
        let position = (f32::from(at - origin) - drag.index as f32 * GAP) as f64 / available as f64;
        let minimum = (MINIMUM_PANE / available).min(0.45) as f64;
        let updated = tab
            .layout
            .moving_divider(&drag.path, drag.index, position, Some(minimum));
        if updated != tab.layout {
            tab.layout = updated;
            cx.notify();
        }
    }

    fn drag_preview_divider(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.preview_drag.clone() else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.preview_drag = None;
            cx.notify();
            return true;
        }
        let Some(container) = self
            .preview_bounds
            .borrow()
            .get(&editor.entity_id())
            .copied()
        else {
            return true;
        };
        let available = (f32::from(container.size.width) - GAP).max(1.0);
        let ratio = f32::from(event.position.x - container.origin.x) / available;
        let changed = editor.update(cx, |tab, _| tab.set_preview_ratio(ratio));
        if changed {
            cx.notify();
        }
        true
    }

    pub(crate) fn end_drag(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let had_drag = self.drag.take().is_some();
        let had_preview = self.preview_drag.take().is_some();
        let had_drop = self.pane_drop.take().is_some();
        let had_workspaces = self.workspaces_drag.take().is_some();
        let had_dragging_pane = take_dragging_pane().is_some();
        let had_sidebar = self.end_sidebar_drag(cx);
        if (had_drag || had_preview || had_drop || had_workspaces || had_dragging_pane)
            && !had_sidebar
        {
            cx.notify();
        }
    }

    /// Double-click on a divider: every child of that split the same size.
    fn even_out(&mut self, tab: u64, path: &[usize], cx: &mut Context<Self>) {
        let Some(t) = self.workspace_mut().tabs.iter_mut().find(|t| t.id == tab) else {
            return;
        };
        let Some(LayoutTree::Split { ratios, .. }) = t.layout.node(path).map(|n| n.equalized())
        else {
            return;
        };
        let mut boundary = 0.0;
        for (index, ratio) in ratios.iter().take(ratios.len() - 1).enumerate() {
            boundary += ratio;
            t.layout = t.layout.moving_divider(path, index, boundary, Some(0.0));
        }
        cx.notify();
    }

    // MARK: Pane commands

    pub(crate) fn split_focused(
        &mut self,
        surface: Surface,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_agent_activity(cx);
        let pane = self.next_id();
        let Some(tab) = self.workspace_mut().active_tab_mut() else {
            return;
        };
        tab.split(pane, surface, axis, false);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Split a specific pane in `tab_id` (not necessarily the focused pane)
    /// with a fresh terminal in that pane's working directory.
    pub(crate) fn split_pane(
        &mut self,
        tab_id: u64,
        pane_id: PaneId,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_agent_activity(cx);
        let dir = self
            .workspace()
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.panes.get(&pane_id))
            .and_then(|s| s.directory(cx))
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| self.workspace().default_directory());
        let surface = self.new_terminal(dir, Vec::new(), window, cx);
        let new_pane = self.next_id();
        let Some(tab) = self
            .workspace_mut()
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
        else {
            return;
        };
        if !tab.panes.contains_key(&pane_id) {
            return;
        }
        tab.layout = tab.layout.splitting(&pane_id, new_pane, axis, false);
        tab.panes.insert(new_pane, surface);
        tab.focused = new_pane;
        tab.zoomed = None;
        tab.preview = false;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Toggle zoom targeting a specific pane in `tab_id`.
    pub(crate) fn toggle_zoom_pane(
        &mut self,
        tab_id: u64,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .workspace_mut()
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
        else {
            return;
        };
        if !tab.is_split() || !tab.panes.contains_key(&pane_id) {
            return;
        }
        if tab.zoomed == Some(pane_id) {
            tab.zoomed = None;
        } else {
            tab.focused = pane_id;
            tab.zoomed = Some(pane_id);
        }
        cx.notify();
    }

    pub(crate) fn focus_neighbor(
        &mut self,
        direction: PaneDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.workspace_mut().active_tab_mut() else {
            return;
        };
        if let Some(next) = tab.layout.neighbor(&tab.focused, direction) {
            tab.focused = next;
            tab.zoomed = None;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn cycle_pane(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.workspace_mut().active_tab_mut() else {
            return;
        };
        let leaves = tab.layout.leaves();
        let Some(index) = leaves.iter().position(|id| *id == tab.focused) else {
            return;
        };
        let count = leaves.len() as i32;
        tab.focused = leaves[((index as i32 + step).rem_euclid(count)) as usize];
        tab.zoomed = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(crate) fn resize_focused(&mut self, direction: PaneDirection, cx: &mut Context<Self>) {
        let Some(tab) = self.workspace_mut().active_tab_mut() else {
            return;
        };
        tab.layout = tab.layout.resizing(&tab.focused, direction, RESIZE_STEP);
        cx.notify();
    }

    pub(crate) fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.workspace_mut().active_tab_mut() else {
            return;
        };
        if tab.is_split() {
            tab.zoomed = if tab.zoomed.is_some() {
                None
            } else {
                Some(tab.focused)
            };
            cx.notify();
        }
    }

    pub(crate) fn equalize(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.workspace_mut().active_tab_mut() {
            tab.layout = tab.layout.equalized();
            cx.notify();
        }
    }

    /// The focused pane of a split into a tab of its own.
    pub(crate) fn move_pane_to_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.workspace().active_tab() else {
            return;
        };
        if !tab.is_split() {
            return;
        }
        self.extract_pane_to_tab(tab.id, tab.focused, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use impulse_git::{ChangeStatus, FileChange, RepoSnapshot};

    fn test_snapshot(root: &str) -> RepoSnapshot {
        RepoSnapshot {
            root: root.into(),
            git_dir: format!("{root}/.git"),
            common_dir: format!("{root}/.git"),
            branch: Some("main".into()),
            head_oid: None,
            is_detached: false,
            is_unborn: false,
            upstream: None,
            ahead: 0,
            behind: 0,
            operation: None,
            staged: vec![FileChange::new("src/staged.rs", ChangeStatus::Modified)],
            unstaged: vec![FileChange::new("src/dirty.rs", ChangeStatus::Modified)],
            untracked: vec![FileChange::new("src/new.rs", ChangeStatus::Untracked)],
            conflicted: vec![FileChange::new("src/conflict.rs", ChangeStatus::Conflicted)],
            stash_count: 0,
            untracked_truncated: false,
        }
    }

    #[test]
    fn pane_header_visibility_respects_setting_splits_and_ports() {
        // "never" hides even when split or listening on ports.
        assert!(!should_show_pane_header("never", 2, true, true));
        assert!(!should_show_pane_header("never", 1, true, true));

        // "always" shows regardless of pane count or ports.
        assert!(should_show_pane_header("always", 1, false, false));
        assert!(should_show_pane_header("always", 1, true, false));

        // Default / "splits": shows for splits and for single terminals with active ports.
        assert!(!should_show_pane_header("splits", 1, true, false));
        assert!(should_show_pane_header("splits", 1, true, true));
        assert!(should_show_pane_header("splits", 2, true, false));
        assert!(should_show_pane_header("splits", 2, false, false));
        assert!(!should_show_pane_header("splits", 1, false, true));
    }

    #[test]
    fn single_pane_drag_gating_disables_drag_without_split() {
        // When pane_headers == "always" on a 1-pane tab, header is shown but
        // dragging stays disabled so no dead drag affordance is advertised.
        let always_single = should_show_pane_header("always", 1, false, false);
        assert!(always_single);
        assert!(!should_enable_pane_drag(always_single, false));

        // Single terminal with active ports also shows header but cannot drag.
        let ports_single = should_show_pane_header("splits", 1, true, true);
        assert!(ports_single);
        assert!(!should_enable_pane_drag(ports_single, false));

        // Hidden header ("never") cannot drag even when split.
        let never_split = should_show_pane_header("never", 2, true, false);
        assert!(!never_split);
        assert!(!should_enable_pane_drag(never_split, true));

        // Split tab with visible header enables dragging.
        let visible_split = should_show_pane_header("splits", 2, true, false);
        assert!(should_enable_pane_drag(visible_split, true));
        assert!(should_enable_pane_drag(true, true));
    }

    #[test]
    fn drop_zone_label_matches_each_drop_action() {
        assert_eq!(drop_zone_label(PaneDropZone::Center), "Swap");
        assert_eq!(
            drop_zone_label(PaneDropZone::Edge(PaneDirection::Left)),
            "Split Left"
        );
        assert_eq!(
            drop_zone_label(PaneDropZone::Edge(PaneDirection::Right)),
            "Split Right"
        );
        assert_eq!(
            drop_zone_label(PaneDropZone::Edge(PaneDirection::Up)),
            "Split Top"
        );
        assert_eq!(
            drop_zone_label(PaneDropZone::Edge(PaneDirection::Down)),
            "Split Bottom"
        );
    }

    #[test]
    fn split_breadcrumb_segments_collapses_deep_leading_directories() {
        let shallow = path_segments(
            Path::new("/repo/impulse-app/src/workbench_panes.rs"),
            Path::new("/repo"),
        );
        let (collapsed, visible, file) = split_breadcrumb_segments(shallow);
        assert!(collapsed.is_empty());
        assert_eq!(
            visible.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            vec!["impulse-app", "src"]
        );
        assert_eq!(
            file.as_ref().map(|(l, _)| l.as_str()),
            Some("workbench_panes.rs")
        );

        let deep = path_segments(Path::new("/repo/a/b/c/d/file.rs"), Path::new("/repo"));
        let (collapsed, visible, file) = split_breadcrumb_segments(deep);
        assert_eq!(
            collapsed
                .iter()
                .map(|(l, _)| l.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert_eq!(
            visible.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            vec!["c", "d"]
        );
        assert_eq!(file.as_ref().map(|(l, _)| l.as_str()), Some("file.rs"));
    }

    #[test]
    fn app_port_tooltip_formats_single_and_multiple_ports() {
        assert_eq!(app_port_tooltip(&[]), None);
        let one = vec![ListeningPort {
            port: 3000,
            pid: 100,
            process: "node".into(),
        }];
        assert_eq!(
            app_port_tooltip(&one).as_deref(),
            Some("Open http://localhost:3000 (node)")
        );
        let two = vec![
            ListeningPort {
                port: 3000,
                pid: 100,
                process: "node".into(),
            },
            ListeningPort {
                port: 5173,
                pid: 101,
                process: "vite".into(),
            },
        ];
        assert_eq!(
            app_port_tooltip(&two).as_deref(),
            Some("Open http://localhost:3000 (node)\nListening: :3000 (node), :5173 (vite)")
        );
    }

    #[test]
    fn terminal_header_cwd_prefers_cwd_and_falls_back_to_workspace_root() {
        assert_eq!(
            terminal_header_cwd("/tmp/project/sub", Path::new("/tmp/project")),
            "/tmp/project/sub"
        );
        assert_eq!(
            terminal_header_cwd("", Path::new("/tmp/project")),
            "/tmp/project"
        );
        assert_eq!(terminal_header_cwd("", Path::new("")), "");
    }

    #[test]
    fn editor_line_badge_shows_only_on_jump_find_or_peek() {
        assert_eq!(editor_line_badge(42, None, false, false), None);
        assert_eq!(editor_line_badge(42, Some(10), false, false), None);
        assert_eq!(editor_line_badge(42, Some(42), false, false), Some(42));
        assert_eq!(editor_line_badge(42, None, true, false), Some(42));
        assert_eq!(editor_line_badge(42, None, false, true), Some(42));
        assert_eq!(editor_line_badge(0, Some(0), true, true), None);
    }

    #[test]
    fn snapshot_file_modification_detection_covers_all_change_sections() {
        let snap = test_snapshot("/repo");
        assert!(snapshot_file_has_modifications(
            &snap,
            Path::new("/repo/src/staged.rs")
        ));
        assert!(snapshot_file_has_modifications(
            &snap,
            Path::new("/repo/src/dirty.rs")
        ));
        assert!(snapshot_file_has_modifications(
            &snap,
            Path::new("/repo/src/new.rs")
        ));
        assert!(snapshot_file_has_modifications(
            &snap,
            Path::new("/repo/src/conflict.rs")
        ));
        assert!(!snapshot_file_has_modifications(
            &snap,
            Path::new("/repo/src/clean.rs")
        ));
        assert!(!snapshot_file_has_modifications(
            &snap,
            Path::new("/other/src/staged.rs")
        ));
    }
}
