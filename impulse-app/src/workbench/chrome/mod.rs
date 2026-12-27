//! The window's chrome, laid out as `WorkbenchView` lays it out: a 40pt
//! titlebar band with the workspace, its branch and its tabs; the left dock
//! (workspaces, then the file tree); and the 24pt status bar. Sizes come
//! from `impulse_kit::chrome::metrics`, colors from `ChromePalette`.

use std::path::{Path, PathBuf};

use std::rc::Rc;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{div, prelude::*, px, svg, AnyElement, Context, FontWeight, Hsla, Window};
use impulse_kit::chrome::{metrics, Rgba as KitRgba};

use crate::settings::store::SettingsStore;
use crate::ui::context_menu::{MenuSpec, RightClickMenu as _};
use crate::util::tabular_figures;
use crate::workbench::tree_watch::file_tree::TreeRow;
use crate::workbench::workspace::{Kind, Surface};
use crate::workbench::{SidebarPanel, Workbench};

use parts::Part;

pub(crate) mod parts;

pub(crate) fn hsla(color: KitRgba) -> Hsla {
    crate::terminal::view::rgba(color).into()
}

pub(crate) fn icon(name: &str, size: f32, color: KitRgba) -> impl IntoElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(hsla(color))
}

/// What the titlebar needs after the part over the sidebar: a tab, the new
/// tab buttons, the agents' buttons, the search field with its text, the
/// diff pill and Linux's window buttons.
const TITLEBAR_FULL_WIDTH: f32 = 700.;

/// `help` and the command's shortcut, as Swift's tooltips have it ("Toggle
/// Sidebar (⌘B)"): the binding in effect, so Linux's on Linux and the
/// user's own when overridden.
pub(crate) fn with_shortcut(help: &str, command: &str, cx: &gpui_kit::App) -> String {
    match impulse_kit::keybindings::display_for(
        command,
        &SettingsStore::get(cx).keybinding_overrides,
        impulse_kit::keybindings::Platform::current(),
    ) {
        Some(keys) => format!("{help} ({keys})"),
        None => help.to_string(),
    }
}

/// Tooltip for an Activity Rail tab showing its positional shortcut (Ctrl+1..6
/// on Linux, ⌥⌘1..6 on macOS) and its command shortcut when distinct.
fn rail_tooltip(help: &str, slot: u8, command: &str, cx: &gpui_kit::App) -> String {
    let platform = impulse_kit::keybindings::Platform::current();
    let positional =
        impulse_kit::menus::fixed_shortcut(impulse_kit::menus::Fixed::SidebarPanel(slot), platform)
            .and_then(|t| impulse_kit::keybindings::Shortcut::parse(&t))
            .map(|s| s.display(platform));
    let cmd_key = impulse_kit::keybindings::display_for(
        command,
        &SettingsStore::get(cx).keybinding_overrides,
        platform,
    );
    match (positional, cmd_key) {
        (Some(pos), Some(cmd)) if pos != cmd => format!("{help} ({pos} · {cmd})"),
        (Some(pos), _) => format!("{help} ({pos})"),
        (None, Some(cmd)) => format!("{help} ({cmd})"),
        (None, None) => help.to_string(),
    }
}

/// Height of a tab row listed inside a workspace card when `sidebar_tabs` is on.
const WORKSPACE_TAB_ROW_HEIGHT: f32 = 24.;

/// `text` cut in the middle to fit `budget`, as CoreText's middle
/// truncation does: the end keeps half the characters, or one more than the
/// start ("fe…che"). GPUI's own `text_ellipsis_middle` cuts to the box flex
/// gives it, so a truncated label draws narrower than the room it keeps;
/// cut here first, the label is exactly as wide as it draws.
#[cfg(test)]
pub(crate) fn truncate_middle(
    text: &str,
    budget: f32,
    measure: impl Fn(&str) -> f32,
) -> gpui_kit::SharedString {
    if measure(text) <= budget {
        return text.to_string().into();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |kept: usize| {
        let front = kept / 2;
        let back = kept - front;
        let mut s: String = chars[..front].iter().collect();
        s.push('\u{2026}');
        s.extend(&chars[chars.len() - back..]);
        s
    };
    // The most characters that fit, by bisection (wider with every one kept).
    let (mut lo, mut hi) = (0usize, chars.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&cut(mid)) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo).into()
}

/// A plain text tooltip.
pub(crate) fn tooltip(
    text: impl Into<gpui_kit::SharedString>,
) -> impl Fn(&mut Window, &mut gpui_kit::App) -> gpui_kit::AnyView + 'static {
    let text = text.into();
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

/// Swift's `ProgressRing`: a faint circle and an arc for `progress`, or a
/// 28% arc turned by `turn` (0 to 1) while it's unknown.
pub(crate) fn progress_ring(
    progress: Option<f32>,
    color: KitRgba,
    size: f32,
    line_width: f32,
    turn: f32,
) -> impl IntoElement {
    gpui_kit::canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            paint_ring_in(bounds, progress, color, line_width, turn, window, cx)
        },
    )
    .size(px(size))
    .flex_none()
}

/// Device-pixel-snapped ring geometry shared by the `PaintQuad` circle track
/// and the rotated `progress-arc.svg` sprite so both have identical odd/even
/// device-pixel parity and an exact integer-device-pixel origin, making
/// GPUI's `snap_bounds` an identity op with zero rotation wobble at any DPI.
#[derive(Clone, Copy, Debug)]
struct RingDeviceLayout {
    quad_bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    quad_radius: gpui_kit::Pixels,
    stroke_width: gpui_kit::Pixels,
    svg_bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    cx_dev: f32,
    cy_dev: f32,
    #[cfg(test)]
    n_quad: i32,
    #[cfg(test)]
    n_svg: i32,
}

fn ring_device_layout(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    line_width: f32,
    scale: f32,
) -> RingDeviceLayout {
    let w_dev = (line_width * scale).round().max(1.0);
    let n_quad = (f32::from(bounds.size.width) * scale + w_dev)
        .round()
        .max(2.0) as i32;
    let center = bounds.center();
    let left_quad = (f32::from(center.x) * scale - n_quad as f32 * 0.5).round();
    let top_quad = (f32::from(center.y) * scale - n_quad as f32 * 0.5).round();
    let cx_dev = left_quad + n_quad as f32 * 0.5;
    let cy_dev = top_quad + n_quad as f32 * 0.5;

    let parity = n_quad.rem_euclid(2);
    let target_svg = f32::from(bounds.size.width) * (24.0 / 21.0) * scale;
    let k = ((target_svg - parity as f32) * 0.5).round() as i32;
    let n_svg = (2 * k + parity).max(if parity == 0 { 2 } else { 3 });
    let left_svg = cx_dev - n_svg as f32 * 0.5;
    let top_svg = cy_dev - n_svg as f32 * 0.5;

    let quad_side = n_quad as f32 / scale;
    let svg_side = n_svg as f32 / scale;
    RingDeviceLayout {
        quad_bounds: gpui_kit::Bounds::new(
            gpui_kit::point(px(left_quad / scale), px(top_quad / scale)),
            gpui_kit::size(px(quad_side), px(quad_side)),
        ),
        quad_radius: px(quad_side * 0.5),
        stroke_width: px(w_dev / scale),
        svg_bounds: gpui_kit::Bounds::new(
            gpui_kit::point(px(left_svg / scale), px(top_svg / scale)),
            gpui_kit::size(px(svg_side), px(svg_side)),
        ),
        cx_dev,
        cy_dev,
        #[cfg(test)]
        n_quad,
        #[cfg(test)]
        n_svg,
    }
}

/// Paint the track ring (and optionally a full 100% foreground ring) as a
/// zero-tessellation `PaintQuad` circle border centered on `layout`'s center.
fn paint_ring_circle_quad(layout: &RingDeviceLayout, color: Hsla, window: &mut Window) {
    window.paint_quad(gpui_kit::quad(
        layout.quad_bounds,
        gpui_kit::Corners::all(layout.quad_radius),
        gpui_kit::transparent_black(),
        gpui_kit::Edges::all(layout.stroke_width),
        color,
        gpui_kit::BorderStyle::Solid,
    ));
}

/// Stroke the foreground progress arc matching `layout`'s device-pixel-snapped
/// center, centerline radius, and stroke width (used for determinate partial
/// progress, or as fallback when the SVG sprite fails to paint).
fn paint_ring_arc(
    layout: &RingDeviceLayout,
    progress: Option<f32>,
    color: KitRgba,
    turn: f32,
    window: &mut Window,
) {
    use std::f32::consts::PI;
    let width = layout.stroke_width;
    let radius = (layout.quad_radius - width * 0.5).max(px(0.));
    let center = layout.quad_bounds.center();
    let start = -PI / 2. + turn * 2. * PI;
    let sweep = progress.unwrap_or(0.28).clamp(0.02, 1.) * 2. * PI;
    let mut path = gpui_kit::PathBuilder::stroke(width);
    let steps = 32;
    for step in 0..=steps {
        let angle = start + sweep * step as f32 / steps as f32;
        let at = gpui_kit::point(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        if step == 0 {
            path.move_to(at);
        } else {
            path.line_to(at);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, hsla(color));
    }
}

/// `progress_ring` painted in `bounds` using a `PaintQuad` track and a cached
/// rotated SVG atlas sprite when `progress` is `None`.
pub(crate) fn paint_ring_in(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    progress: Option<f32>,
    color: KitRgba,
    line_width: f32,
    turn: f32,
    window: &mut Window,
    cx: &gpui_kit::App,
) {
    let scale = window.scale_factor();
    let layout = ring_device_layout(bounds, line_width, scale);
    paint_ring_circle_quad(&layout, hsla(color.opacity(0.25)), window);
    match progress {
        None => {
            let angle = gpui_kit::radians(turn * std::f32::consts::TAU);
            let pivot_px = gpui_kit::point(px(layout.cx_dev), px(layout.cy_dev));
            let matrix = gpui_kit::TransformationMatrix::unit()
                .translate(pivot_px.scale(1.0))
                .rotate(angle)
                .translate(pivot_px.scale(-1.0));
            if window
                .paint_svg(
                    layout.svg_bounds,
                    "icons/progress-arc.svg".into(),
                    crate::settings::resources::own_icon("progress-arc.svg"),
                    matrix,
                    hsla(color),
                    cx,
                )
                .is_err()
            {
                paint_ring_arc(&layout, None, color, turn, window);
            }
        }
        Some(p) if p >= 0.999 => {
            paint_ring_circle_quad(&layout, hsla(color), window);
        }
        Some(p) => {
            paint_ring_arc(&layout, Some(p), color, turn, window);
        }
    }
}

/// Chrome tab label for `surface`, stripping animated spinner glyphs from
/// recognized agent terminal titles so tabs match `TerminalView::chrome_key`.
pub(crate) fn surface_tab_title(surface: &Surface, cx: &gpui_kit::App) -> String {
    match surface {
        Surface::Terminal(t) => {
            let shown = t.read(cx).chrome_title();
            if shown.is_empty() {
                crate::workbench::workspace::shell_name()
            } else {
                shown.to_string()
            }
        }
        other => other.title(cx),
    }
}

/// Swift's `ChromeSegmented`: the frame holding its segments.
pub(crate) fn segmented(p: &impulse_kit::chrome::ChromePalette) -> gpui_kit::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(metrics::RADIUS_SMALL + 2.))
        .bg(hsla(p.hover))
        .border_1()
        .border_color(hsla(p.hairline))
}

/// One of `segmented`'s options: semibold on a raised, lightly shadowed
/// pill when selected.
pub(crate) fn segment(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    selected: bool,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(10.))
        .h(px(20.))
        .rounded(px(metrics::RADIUS_SMALL))
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(hsla(if selected { p.text } else { p.text_secondary }))
        .when(selected, |d| d.bg(hsla(p.raised)).shadow_xs())
        .when(!selected, |d| {
            d.hover(|s| s.bg(hsla(p.hover)).text_color(hsla(p.text)))
        })
        .whitespace_nowrap()
        .child(label.into())
}

/// AppKit's segmented control (SwiftUI's `.segmented` picker): a 24-high
/// track, segments of equal width, the selected one raised, a hairline
/// between two that aren't.
#[allow(clippy::too_many_arguments)]
pub(crate) fn native_segmented(
    id: &'static str,
    labels: Vec<gpui_kit::SharedString>,
    selected: usize,
    segment_width: f32,
    light: bool,
    disabled: bool,
    on_select: impl Fn(usize, &mut Window, &mut gpui_kit::App) + 'static,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let ink = if light {
        KitRgba::BLACK
    } else {
        KitRgba::WHITE
    };
    let on_select = Rc::new(on_select);
    let count = labels.len();
    let mut track = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(24.))
        .p(px(1.))
        .rounded(px(7.))
        .bg(hsla(ink.opacity(if light { 0.06 } else { 0.075 })))
        .text_size(px(13.))
        .text_color(hsla(ink.opacity(if disabled { 0.35 } else { 0.88 })));
    for (index, label) in labels.into_iter().enumerate() {
        let on_select = on_select.clone();
        let chosen = index == selected;
        track = track.child(
            div()
                .id((id, index))
                .relative()
                .w(px(segment_width))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .when(chosen, |d| {
                    d.bg(if light {
                        gpui_kit::white()
                    } else {
                        hsla(KitRgba::WHITE.opacity(0.2))
                    })
                    .shadow_xs()
                })
                .when(!disabled, |d| {
                    d.on_click(move |_, window, cx| on_select(index, window, cx))
                })
                // A hairline before a segment, between two unselected ones.
                .when(
                    index > 0 && !chosen && index - 1 != selected && count > 1,
                    |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(5.))
                                .bottom(px(5.))
                                .w(px(1.))
                                .bg(hsla(ink.opacity(0.15))),
                        )
                    },
                )
                .child(label),
        );
    }
    track
}

/// Device-pixel-snapped bounds and rotation pivot for `spinner()`, matching
/// `paint_ring_in` so rotated spoke frames have zero wobble at fractional DPI.
#[derive(Clone, Copy, Debug)]
struct SpinnerDeviceLayout {
    svg_bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    cx_dev: f32,
    cy_dev: f32,
    #[cfg(test)]
    n_svg: i32,
}

fn spinner_device_layout(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    scale: f32,
) -> SpinnerDeviceLayout {
    let n_svg = (f32::from(bounds.size.width) * scale).round().max(2.0) as i32;
    let center = bounds.center();
    let left_svg = (f32::from(center.x) * scale - n_svg as f32 * 0.5).round();
    let top_svg = (f32::from(center.y) * scale - n_svg as f32 * 0.5).round();
    let cx_dev = left_svg + n_svg as f32 * 0.5;
    let cy_dev = top_svg + n_svg as f32 * 0.5;
    let svg_side = n_svg as f32 / scale;
    SpinnerDeviceLayout {
        svg_bounds: gpui_kit::Bounds::new(
            gpui_kit::point(px(left_svg / scale), px(top_svg / scale)),
            gpui_kit::size(px(svg_side), px(svg_side)),
        ),
        cx_dev,
        cy_dev,
        #[cfg(test)]
        n_svg,
    }
}

/// The macOS spinner (a small `ProgressView` at 0.8): eight rounded spokes
/// turning clockwise a spoke per `step`, the newest brightest. `color` is
/// the label color it's drawn in at low strength.
pub(crate) fn spinner(color: KitRgba, size: f32, step: usize) -> impl IntoElement {
    let angle = gpui_kit::radians((step % 8) as f32 * std::f32::consts::FRAC_PI_4);
    gpui_kit::canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let layout = spinner_device_layout(bounds, window.scale_factor());
            let pivot_px = gpui_kit::point(px(layout.cx_dev), px(layout.cy_dev));
            let matrix = gpui_kit::TransformationMatrix::unit()
                .translate(pivot_px.scale(1.0))
                .rotate(angle)
                .translate(pivot_px.scale(-1.0));
            let _ = window.paint_svg(
                layout.svg_bounds,
                "icons/spinner-spokes.svg".into(),
                crate::settings::resources::own_icon("spinner-spokes.svg"),
                matrix,
                hsla(color),
                cx,
            );
        },
    )
    .size(px(size))
    .flex_none()
}

/// Text set with Swift's `.tracking(0.6)` (its uppercase section headers):
/// GPUI has no letter spacing, so each character is laid out on its own,
/// 0.6 apart.
pub(crate) fn tracked(text: &str) -> gpui_kit::Div {
    div().flex().gap(px(0.6)).children(
        text.chars()
            .map(|c| if c == ' ' { '\u{a0}' } else { c }.to_string()),
    )
}

/// A sidebar row's highlight, inset 6 from the row's edges (Swift's
/// `rowBackground`): the selection, else the hover while `group` is hovered.
/// The row is `relative` and takes this as its first child.
pub(crate) fn row_background(
    selected: bool,
    group: &'static str,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Div {
    let hover = hsla(p.hover);
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(6.))
        .right(px(6.))
        .rounded(px(metrics::RADIUS_SMALL + 1.))
        .when(selected, |d| d.bg(hsla(p.selection)))
        .when(!selected, |d| d.group_hover(group, move |s| s.bg(hover)))
}

/// A drawer filter input (`p.chrome` bg, `1px p.hairline_strong` border,
/// leading `search` icon, trailing clear `x` button).
pub(crate) fn drawer_filter_input(
    clear_id: &'static str,
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    p: &impulse_kit::chrome::ChromePalette,
    window: &Window,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    use gpui_kit::component::input::Input;
    use gpui_kit::component::Sizable as _;
    use gpui_kit::Focusable as _;
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let empty = state.read(cx).value().is_empty();
    let clear = state.clone();
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(8.))
        .rounded(px(metrics::RADIUS - 1.))
        .bg(hsla(p.chrome))
        .border_1()
        .border_color(hsla(if focused {
            p.focus_ring
        } else {
            p.hairline_strong
        }))
        .child(icon("search", 12., p.text_tertiary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(state).small().appearance(false).px_0()),
        )
        .when(!empty, |field| {
            field.child(
                div()
                    .id(clear_id)
                    .flex_none()
                    .cursor_pointer()
                    .tooltip(tooltip("Clear"))
                    .on_click(move |_, window, cx| {
                        clear.update(cx, |state, cx| state.clean(window, cx))
                    })
                    .child(icon("x", 10., p.text_tertiary)),
            )
        })
}

/// Filter flattened file-tree rows by a case-insensitive multi-token query,
/// preserving ancestor directory rows of any matching entry in O(N).
pub(crate) fn filter_tree_rows(rows: &[TreeRow], query: &str) -> Vec<TreeRow> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return rows.to_vec();
    }
    let tokens: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();
    let mut keep = vec![false; rows.len()];
    let mut dir_stack: Vec<(usize, usize)> = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        while dir_stack
            .last()
            .is_some_and(|&(depth, _)| depth >= row.depth)
        {
            dir_stack.pop();
        }
        let path_text = row.path.to_string_lossy().to_lowercase();
        let matched = tokens.iter().all(|token| path_text.contains(token));
        if matched {
            keep[idx] = true;
            for &(_, ancestor_idx) in &dir_stack {
                keep[ancestor_idx] = true;
            }
        }
        if row.is_dir {
            dir_stack.push((row.depth, idx));
        }
    }
    rows.iter()
        .enumerate()
        .filter(|&(i, _)| keep[i])
        .map(|(_, row)| row.clone())
        .collect()
}

/// A filter field as Swift's `ChromeTextField`: 24 high, the icon inside,
/// the content color with a hairline that turns into the focus ring.
pub(crate) fn chrome_text_field(
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    icon_name: &str,
    p: &impulse_kit::chrome::ChromePalette,
    window: &Window,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    use gpui_kit::component::input::Input;
    use gpui_kit::component::Sizable as _;
    use gpui_kit::Focusable as _;
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    let empty = state.read(cx).value().is_empty();
    let clear = state.clone();
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(metrics::RADIUS_SMALL + 1.))
        .bg(hsla(p.content))
        .border_1()
        .border_color(hsla(if focused {
            p.focus_ring
        } else {
            p.hairline_strong
        }))
        .child(icon(icon_name, 12., p.text_tertiary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(state).small().appearance(false).px_0()),
        )
        // Swift's clear button: a 10 pt x at the field's end, not GPUI
        // Kit's, which sits further in.
        .when(!empty, |field| {
            field.child(
                div()
                    .id("chrome-field-clear")
                    .flex_none()
                    .tooltip(tooltip("Clear"))
                    .on_click(move |_, window, cx| {
                        clear.update(cx, |state, cx| state.clean(window, cx))
                    })
                    .child(icon("x", 10., p.text_tertiary)),
            )
        })
}

/// `~/…` for paths in the home folder.
/// "+41 −9" in the git colors (the Swift `DiffStat`).
pub(crate) fn diff_stat(
    added: usize,
    removed: usize,
    p: &impulse_kit::chrome::ChromePalette,
) -> impl IntoElement {
    div()
        .flex()
        .gap(px(4.))
        .font_family("JetBrains Mono")
        .text_size(px(11.))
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
}

/// One status-bar entry (the Swift `StatusItem`): an icon and a label.
/// One that does something is a `status_button`.
pub(crate) fn status_item(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: Option<&str>,
    help: &str,
    tint: Option<KitRgba>,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let color = tint.unwrap_or(p.text_secondary);
    let help: gpui_kit::SharedString = help.to_string().into();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(24.))
        .px(px(6.))
        .rounded(px(metrics::RADIUS_SMALL))
        .whitespace_nowrap()
        .text_color(hsla(color))
        .aria_label(help.clone())
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
        })
        .children(icon_name.map(|name| icon(name, metrics::ICON_SMALL, color)))
}

/// A status item with an action: a button, tinted on hover (Swift
/// highlights only these). The caller adds its click.
pub(crate) fn status_button(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: Option<&str>,
    help: &str,
    tint: Option<KitRgba>,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    status_item(id, icon_name, help, tint, p)
        .role(gpui_kit::Role::Button)
        .cursor_pointer()
        .hover(|s| s.bg(hsla(p.hover)))
}

/// A clickable status bar item that opens a platform dropdown menu (`NSMenu`
/// on macOS, `PopupMenu` on Linux).
fn status_dropdown(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: Option<&str>,
    label: String,
    help: &str,
    p: &impulse_kit::chrome::ChromePalette,
    build: impl Fn(&mut Window, &mut gpui_kit::App) -> MenuSpec + 'static,
) -> AnyElement {
    use crate::ui::context_menu::DropdownMenuButton as _;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::Sizable as _;
    let mut btn = Button::new(id)
        .ghost()
        .compact()
        .xsmall()
        .label(label)
        .tooltip(help.to_string())
        .h(px(24.))
        .px(px(6.))
        .rounded(px(metrics::RADIUS_SMALL))
        .text_size(px(12.))
        .text_color(hsla(p.text_secondary));
    if let Some(name) = icon_name {
        btn = btn.icon(gpui_kit::component::Icon::empty().path(format!("icons/{name}.svg")));
    }
    btn.dropdown(build)
}

/// A compact framed action button in the `32px` unified bottom bar.
#[allow(clippy::too_many_arguments)]
fn bottom_bar_button(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: &str,
    icon_color: KitRgba,
    label: impl Into<gpui_kit::SharedString>,
    hint: Option<String>,
    help: impl Into<gpui_kit::SharedString>,
    raised: bool,
    enabled: bool,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let label: gpui_kit::SharedString = label.into();
    let help: gpui_kit::SharedString = help.into();
    let (bg, border, fg, hover_bg, hover_border, hover_fg) = if raised {
        (
            p.raised,
            p.hairline_strong,
            p.text,
            p.raised.mix(p.text, 0.06),
            p.hairline_strong,
            p.text,
        )
    } else {
        (
            p.panel,
            p.hairline,
            p.text_secondary,
            p.panel.mix(p.text, 0.05),
            p.hairline_strong,
            p.text,
        )
    };
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(24.))
        .px(px(7.))
        .rounded(px(metrics::RADIUS))
        .bg(hsla(bg))
        .border_1()
        .border_color(hsla(border))
        .text_size(px(12.))
        .text_color(hsla(fg))
        .whitespace_nowrap()
        .tooltip(tooltip(help))
        .when(!enabled, |d| d.opacity(0.45))
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| {
                s.bg(hsla(hover_bg))
                    .border_color(hsla(hover_border))
                    .text_color(hsla(hover_fg))
            })
        })
        .child(icon(icon_name, metrics::ICON_SMALL, icon_color))
        .child(label)
        .children(hint.map(|hint| {
            div()
                .text_size(px(11.))
                .text_color(hsla(p.text_secondary))
                .child(hint)
        }))
}

/// A compact framed dropdown button in the `32px` unified bottom bar, matching
/// `bottom_bar_button`'s geometry and surface treatment.
#[allow(clippy::too_many_arguments)]
fn bottom_bar_dropdown(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: &str,
    icon_color: KitRgba,
    label: impl Into<gpui_kit::SharedString>,
    help: impl Into<gpui_kit::SharedString>,
    raised: bool,
    enabled: bool,
    p: &impulse_kit::chrome::ChromePalette,
    cx: &gpui_kit::App,
    build: impl Fn(&mut Window, &mut gpui_kit::App) -> MenuSpec + 'static,
) -> AnyElement {
    use crate::ui::context_menu::DropdownMenuButton as _;
    use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
    use gpui_kit::component::{Disableable as _, Sizable as _};
    let (bg, border, fg, hover_bg) = if raised {
        (
            p.raised,
            p.hairline_strong,
            p.text,
            p.raised.mix(p.text, 0.06),
        )
    } else {
        (
            p.panel,
            p.hairline,
            p.text_secondary,
            p.panel.mix(p.text, 0.05),
        )
    };
    let variant = ButtonCustomVariant::new(cx)
        .color(hsla(bg))
        .foreground(hsla(fg))
        .hover(hsla(hover_bg))
        .active(hsla(p.pressed));
    let btn = Button::new(id)
        .custom(variant)
        .compact()
        .xsmall()
        .label(label.into())
        .tooltip(help.into())
        .h(px(24.))
        .px(px(7.))
        .rounded(px(metrics::RADIUS))
        .border_1()
        .border_color(hsla(border))
        .text_size(px(12.))
        .icon(
            gpui_kit::component::Icon::empty()
                .path(format!("icons/{icon_name}.svg"))
                .size(px(metrics::ICON_SMALL))
                .text_color(hsla(icon_color)),
        );
    if enabled {
        btn.dropdown(build)
    } else {
        btn.disabled(true).opacity(0.45).into_any_element()
    }
}

/// Cached installed coding agents (`(display_name, command)`), populated off
/// the main thread so `status_bar()` never blocks rendering.
static INSTALLED_AGENTS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
static INSTALLED_AGENTS_LOADING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn detect_installed_agents() -> Vec<(String, String)> {
    impulse_kit::agents::known_agents::built_in()
        .iter()
        .filter_map(|kind| {
            let cmd = kind.names.first()?;
            impulse_kit::shell::login::which(cmd)?;
            Some((kind.display_name.clone(), cmd.clone()))
        })
        .collect()
}

fn ensure_installed_agents_scan(cx: &gpui_kit::App) {
    if INSTALLED_AGENTS.get().is_some() {
        return;
    }
    if INSTALLED_AGENTS_LOADING
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_ok()
    {
        cx.background_spawn(async {
            let _ = INSTALLED_AGENTS.set(detect_installed_agents());
        })
        .detach();
    }
}

fn installed_agents_cached() -> &'static [(String, String)] {
    INSTALLED_AGENTS.get_or_init(detect_installed_agents)
}

/// A status item's label that gives way, with an ellipsis, when the bar
/// runs out of room (a long branch or folder); its item shrinks with it.
fn shrinking(
    item: gpui_kit::Stateful<gpui_kit::Div>,
    label: String,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    item.flex_shrink(1.).min_w_0().child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(label),
    )
}

pub(crate) fn abbreviate_home(path: &str) -> String {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| {
        crate::workbench::workspace::home()
            .to_string_lossy()
            .into_owned()
    });
    match path.strip_prefix(home.as_str()) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

impl Workbench {
    /// The sidebar's current panel has the keyboard.
    pub(crate) fn panel_has_focus(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        use gpui_kit::Focusable as _;
        match self.panel {
            SidebarPanel::Workspaces => false,
            SidebarPanel::Files => {
                self.tree_focus.contains_focused(window, cx)
                    || self
                        .files_filter
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
            SidebarPanel::Changes => self.changes_panel_focused(window, cx),
            SidebarPanel::History => self.history_panel.read(cx).is_focused(window, cx),
            SidebarPanel::Search => self.search.read(cx).is_focused(window, cx),
            SidebarPanel::Activity => false,
        }
    }

    /// Visible file-tree rows after applying the Files drawer's filter input.
    /// Returns the cached `Rc` directly (zero clones) when the filter is empty.
    fn filtered_tree_rows(&mut self, cx: &mut Context<Self>) -> std::rc::Rc<Vec<TreeRow>> {
        let query = self.files_filter.read(cx).value().to_string();
        let rows = self.tree_rows(cx);
        if query.trim().is_empty() {
            rows
        } else {
            std::rc::Rc::new(filter_tree_rows(&rows, &query))
        }
    }

    /// ⇧⌘E: the tree takes the keyboard, its selection on the open file
    /// (else its first row).
    pub(crate) fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.tree_focus, cx);
        let rows = self.filtered_tree_rows(cx);
        let open = self.active_editor().map(|e| e.read(cx).path.clone());
        let current = self.tree_selection.clone().or(open);
        if !rows.iter().any(|r| Some(&r.path) == current.as_ref()) {
            self.tree_selection = rows.first().map(|r| r.path.clone());
        } else {
            self.tree_selection = current;
        }
        cx.notify();
    }

    /// The tree's keys (Swift's file list): ↑↓ move, → expands or steps
    /// into a folder, ← collapses or goes to the parent, Return opens a
    /// file or toggles a folder.
    fn tree_key(
        &mut self,
        event: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
            self.focus_active(window, cx);
            cx.stop_propagation();
            return;
        }
        let rows = self.filtered_tree_rows(cx);
        if rows.is_empty() {
            return;
        }
        let index = rows
            .iter()
            .position(|r| Some(&r.path) == self.tree_selection.as_ref());
        let select = |this: &mut Self, i: usize| {
            let i = i.min(rows.len() - 1);
            this.tree_selection = Some(rows[i].path.clone());
            this.tree_scroll
                .scroll_to_item(i, gpui_kit::ScrollStrategy::Nearest);
        };
        let row = index.map(|i| &rows[i]);
        let expanded = |path: &PathBuf, this: &Self| this.workspace().expanded_dirs.contains(path);
        match event.keystroke.key.as_str() {
            "up" => select(self, index.map_or(0, |i| i.saturating_sub(1))),
            "down" => select(self, index.map_or(0, |i| i + 1)),
            "right" => match row {
                Some(r) if r.is_dir && !expanded(&r.path, self) => {
                    self.toggle_dir(r.path.clone(), cx)
                }
                Some(r) if r.is_dir => {
                    if let Some(i) =
                        index.filter(|i| rows.get(i + 1).is_some_and(|n| n.depth > r.depth))
                    {
                        select(self, i + 1);
                    }
                }
                _ => return,
            },
            "left" => match row {
                Some(r) if r.is_dir && expanded(&r.path, self) => {
                    self.toggle_dir(r.path.clone(), cx)
                }
                Some(r) => {
                    if let Some(parent) = rows[..index.unwrap_or(0)]
                        .iter()
                        .rposition(|p| p.is_dir && p.depth + 1 == r.depth)
                    {
                        select(self, parent);
                    }
                }
                None => return,
            },
            "enter" => match row {
                Some(r) if r.is_dir => self.toggle_dir(r.path.clone(), cx),
                Some(r) => {
                    let path = r.path.clone();
                    self.open_file(&path, window, cx);
                }
                None => return,
            },
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn toggle_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.change_open_folders(
            |open| {
                if !open.remove(&path) {
                    open.insert(path);
                }
            },
            cx,
        );
    }

    /// A tab's context menu. Its actions find the tab by id when chosen:
    /// tabs can close or move while the menu is open.
    fn tab_menu(
        &self,
        ws: usize,
        index: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui_kit::App) -> MenuSpec + 'static {
        type Run = Rc<dyn Fn(&mut Workbench, usize, usize, &mut Window, &mut Context<Workbench>)>;
        let workspace = &self.workspaces[ws];
        let tab = &workspace.tabs[index];
        let current = ws == self.active;
        let mut items: Vec<(&'static str, Option<Run>)> = vec![
            (
                if tab.pinned { "Unpin Tab" } else { "Pin Tab" },
                Some(Rc::new(|w, ws, t, _, cx| w.toggle_pin(ws, t, cx))),
            ),
            (
                "Close Tab",
                Some(Rc::new(|w, ws, t, window, cx| {
                    w.active = ws;
                    w.close_tab_at(t, window, cx)
                })),
            ),
            ("", None),
        ];
        if current && index != workspace.active {
            items.push((
                "Move into Current Tab, Right",
                Some(Rc::new(|w, _, t, window, cx| {
                    w.join_tab(t, false, window, cx)
                })),
            ));
            items.push((
                "Move into Current Tab, Below",
                Some(Rc::new(|w, _, t, window, cx| {
                    w.join_tab(t, true, window, cx)
                })),
            ));
            items.push(("", None));
        } else if current && tab.is_split() {
            items.push((
                "Even Out Panes",
                Some(Rc::new(|w, _, _, window, cx| {
                    w.run_command("equalize_panes", window, cx)
                })),
            ));
            items.push((
                "Move Pane to New Tab",
                Some(Rc::new(|w, _, _, window, cx| {
                    w.run_command("move_pane_to_tab", window, cx)
                })),
            ));
            items.push(("", None));
        }
        items.push((
            "New Tab",
            Some(Rc::new(|w, _, _, window, cx| {
                w.run_command("new_tab", window, cx)
            })),
        ));
        let (id, workbench) = (tab.id, cx.entity().downgrade());
        move |_, _| {
            let mut menu = MenuSpec::new();
            for (title, run) in &items {
                let Some(run) = run.clone() else {
                    menu = menu.separator();
                    continue;
                };
                let workbench = workbench.clone();
                menu = menu.item(*title, move |window, cx| {
                    let _ = workbench.update(cx, |w, cx| {
                        let found = w.workspaces.iter().enumerate().find_map(|(ws, workspace)| {
                            let t = workspace.tabs.iter().position(|t| t.id == id)?;
                            Some((ws, t))
                        });
                        if let Some((ws, t)) = found {
                            run(w, ws, t, window, cx)
                        }
                    });
                });
            }
            menu
        }
    }

    /// `sidebar_tabs`: the sidebar lists the tabs (while it's shown on the
    /// Workspaces drawer and the active workspace isn't collapsed) and the
    /// titlebar doesn't.
    pub(crate) fn tabs_in_sidebar(&self, cx: &gpui_kit::App) -> bool {
        let active_collapsed = self
            .workspaces
            .get(self.active)
            .is_some_and(|ws| self.repository_collapsed(&crate::tasks::group_key(ws)));
        tabs_in_sidebar_active(
            SettingsStore::get(cx).sidebar_tabs,
            self.sidebar_shown,
            self.panel,
            active_collapsed,
        )
    }

    /// A tab's 16-point trailing slot (Swift's `trailingAccessory` and
    /// `WorkspaceTabRow.trailing`): the close button on a hover circle while
    /// `group` is hovered, unless the tab is pinned; else the attention dot,
    /// else the unsaved dot, else the pin.
    #[allow(clippy::too_many_arguments)]
    fn tab_close_slot(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        group: &'static str,
        title: &str,
        x_size: f32,
        dot: f32,
        (attention, dirty, pinned): (bool, bool, bool),
        close: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    ) -> impl IntoElement {
        let p = &self.palette;
        let indicator = if attention {
            Some(crate::agents::views::status_dot(dot, p.attention))
        } else if dirty {
            Some(crate::agents::views::status_dot(dot, p.text_secondary))
        } else if pinned {
            Some(icon("pin", 10., p.text_tertiary).into_any_element())
        } else {
            None
        };
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .when(!pinned, |d| {
                d.role(gpui_kit::Role::Button)
                    .aria_label(format!("Close {title}"))
                    .cursor_pointer()
                    .on_click(close)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(hsla(p.hover))
                            .invisible()
                            .group_hover(group, |s| s.visible())
                            .child(icon("x", x_size, p.text_secondary)),
                    )
            })
            .children(indicator.map(|indicator| {
                div()
                    .when(!pinned, |d| d.group_hover(group, |s| s.invisible()))
                    .child(indicator)
            }))
    }

    pub(crate) fn titlebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        // macOS draws its traffic lights in this inset, gone in full screen
        // (Swift's `isFullScreen ? 6`); on Linux the window controls are
        // Impulse's own (client-side decorations).
        let leading = if !cfg!(target_os = "macos") {
            12.0
        } else if window.is_fullscreen() {
            6.0
        } else {
            metrics::TRAFFIC_LIGHT_INSET
        };
        // Transparent spacing over the full-bleed background drag layer so
        // every non-control pixel of the titlebar drags and double-click-zooms.
        let space = |width: f32| div().flex_none().w(px(width)).h_full();
        let workspace = self.workspace();
        let tabs_in_sidebar = self.tabs_in_sidebar(cx);
        let shortcut = impulse_kit::keybindings::display_for(
            "command_palette",
            &SettingsStore::get(cx).keybinding_overrides,
            impulse_kit::keybindings::Platform::current(),
        )
        .unwrap_or_default();
        // Tabs past the width scroll, the active one kept in view (Swift's
        // tab strip). Built only when shown in the titlebar so `tab_icon`
        // doesn't register phantom working rings into `RingLayer` (or build
        // unused DOM) while tabs live in the sidebar.
        let tabs = (!tabs_in_sidebar).then(|| {
            let tab_paths: Vec<Option<std::path::PathBuf>> = workspace
                .tabs
                .iter()
                .map(|tab| {
                    tab.focused_surface()
                        .editor()
                        .map(|e| e.read(cx).path.clone())
                        .filter(|p| !p.as_os_str().is_empty())
                })
                .collect();
            let tab_path_refs: Vec<Option<&Path>> =
                tab_paths.iter().map(|p| p.as_deref()).collect();
            let disambiguations = impulse_kit::path_labels::disambiguate_paths(&tab_path_refs);
            let mut tabs = div()
                .id("titlebar-tabs")
                .flex()
                .items_center()
                .gap(px(2.))
                .min_w_0()
                .overflow_x_scroll()
                .track_scroll(&self.tab_scroll);
            if let Some(active) = workspace.tabs.get(workspace.active) {
                if self.tab_scrolled_to.get() != Some(active.id) {
                    self.tab_scrolled_to.set(Some(active.id));
                    self.tab_scroll.scroll_to_item(workspace.active);
                }
            }
            let ws_index = self.active;
            let dragging_id = dragging_tab_id(cx);
            let workbench_weak = cx.entity().downgrade();
            let drop_accent = hsla(p.accent);
            for (index, tab) in workspace.tabs.iter().enumerate() {
                let active = index == workspace.active;
                let surface = tab.focused_surface();
                let dirty = tab.panes.values().any(|s| s.is_dirty(cx));
                let attention = !active && Self::tab_needs_attention(tab, cx);
                let color = if active { p.text } else { p.text_secondary };
                let compact = tab.pinned;
                let tab_pinned = tab.pinned;
                let drop_color = hsla(p.selection);
                let dragging_self = dragging_id == Some(tab.id);
                let drag_wb = workbench_weak.clone();
                let title = surface_tab_title(surface, cx);
                let working_elapsed = Self::tab_working_elapsed(tab, cx)
                    .map(crate::tasks::sidebar::format_elapsed_compact);
                let disambig = disambiguations.get(index).cloned().flatten();
                let full_label = match &disambig {
                    Some(dir) => format!("{dir}{title}"),
                    None => title.clone(),
                };
                // The title, the preview hint and a program's status.
                let help = std::iter::once(full_label.clone())
                    .chain(
                        tab.preview
                            .then(|| "Preview: double-click to keep".to_string()),
                    )
                    .chain(
                        surface
                            .terminal()
                            .and_then(|t| t.read(cx).session_status.summary()),
                    )
                    .collect::<Vec<_>>()
                    .join("\n");
                // Read out as the title, then whether it's unsaved, waiting or
                // a preview (Swift's tab accessibility label).
                let spoken = [
                    Some(full_label),
                    dirty.then(|| "unsaved".to_string()),
                    attention.then(|| "needs attention".to_string()),
                    tab.preview.then(|| "preview".to_string()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ");
                let icon_color = if active {
                    if surface.terminal().is_some() {
                        p.accent
                    } else {
                        p.text
                    }
                } else {
                    p.text_tertiary
                };
                let mut t = div()
                    .id(("tab", tab.id))
                    .flex_none()
                    .block_mouse_except_scroll()
                    .role(gpui_kit::Role::Tab)
                    .aria_label(spoken)
                    .aria_selected(active)
                    .group("tab")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(metrics::TAB_HEIGHT))
                    .pl(px(if compact { 8. } else { 10. }))
                    .pr(px(if compact { 8. } else { 6. }))
                    .rounded(px(metrics::RADIUS))
                    .text_color(hsla(color))
                    .when(dragging_self, |d| d.opacity(0.35))
                    // The active tab stays raised under the pointer (Swift's
                    // `selected ? raised : hovered ? hover : clear`).
                    .when(!active, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .on_click(
                        cx.listener(move |w, event: &gpui_kit::ClickEvent, window, cx| {
                            if event.click_count() >= 2 {
                                w.keep_tab(index, cx);
                            }
                            w.activate_tab(index, window, cx)
                        }),
                    )
                    .on_drag(
                        DraggedTab {
                            ws: ws_index,
                            index,
                            id: tab.id,
                            pinned: tab_pinned,
                            title: title.clone(),
                        },
                        move |dragged, _, _, cx| spawn_tab_drag_preview(&drag_wb, dragged, cx),
                    )
                    .drag_over::<DraggedTab>(move |style, dragged, _, _| {
                        if dragged.ws != ws_index
                            || dragged.index == index
                            || dragged.pinned != tab_pinned
                        {
                            return style;
                        }
                        let style = style.bg(drop_color);
                        if dragged.index < index {
                            style.border_r_2().border_color(drop_accent)
                        } else {
                            style.border_l_2().border_color(drop_accent)
                        }
                    })
                    .on_drop(cx.listener(move |w, dragged: &DraggedTab, _, cx| {
                        if dragged.ws == ws_index {
                            cx.stop_propagation();
                            w.move_tab(dragged.index, index, cx);
                        }
                    }))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(help.clone()).build(window, cx)
                    })
                    .child(self.tab_icon(tab, surface.icon(), metrics::ICON, icon_color, cx));
                if compact {
                    if attention || dirty {
                        let dot_color = if attention {
                            p.attention
                        } else {
                            p.text_secondary
                        };
                        t = t.child(crate::agents::views::status_dot(6., dot_color));
                    }
                } else {
                    let panes = tab.panes.len();
                    t = t
                        .child(
                            div()
                                .flex()
                                .min_w_0()
                                .items_center()
                                .max_w(px(260.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(13.))
                                .when(active, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                                .when(tab.preview, |d| d.italic())
                                .when_some(disambig, |d, dir| {
                                    d.child(
                                        div()
                                            .flex_shrink(3.)
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis_start()
                                            .font_weight(FontWeight::NORMAL)
                                            .text_color(hsla(p.text_tertiary))
                                            .child(dir),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_shrink(1.)
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .child(title.clone()),
                                )
                                .when_some(working_elapsed, |d, elapsed| {
                                    d.child(
                                        div()
                                            .flex_none()
                                            .ml(px(4.))
                                            .font_features(tabular_figures())
                                            .child(format!("({elapsed})")),
                                    )
                                }),
                        )
                        .when(panes > 1, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(icon(
                                        if tab.zoomed.is_some() {
                                            "maximize-2"
                                        } else {
                                            "columns-2"
                                        },
                                        10.,
                                        p.text_tertiary,
                                    ))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(10.))
                                            .text_color(hsla(p.text_tertiary))
                                            .child(panes.to_string()),
                                    ),
                            )
                        })
                        .child(self.tab_close_slot(
                            ("close", tab.id),
                            "tab",
                            &title,
                            11.,
                            7.,
                            (attention, dirty, false),
                            cx.listener(move |w, _, window, cx| {
                                cx.stop_propagation();
                                w.close_tab_at(index, window, cx)
                            }),
                        ));
                }
                if active {
                    t = t.bg(hsla(p.raised)).relative().child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(6.))
                            .right(px(6.))
                            .h(px(2.))
                            .rounded_full()
                            .bg(hsla(p.accent)),
                    );
                }
                let t = t.right_click_menu(self.tab_menu(self.active, index, cx));
                tabs = tabs.child(t);
            }
            tabs
        });
        let sidebar_visible = self.sidebar_shown;
        let repo = (workspace.kind != Kind::Scratch)
            .then(|| crate::git::repository_state::RepositoryStore::summary(&workspace.root, cx))
            .flatten();
        let ws_icon = match (
            workspace.kind,
            repo.is_some() || !workspace.branch.is_empty(),
        ) {
            (Kind::Scratch, _) => "square-terminal",
            (Kind::Folder, true) => "folder-git-2",
            (Kind::Folder, false) => "folder",
        };
        let menu_button = crate::workbench::menus::menu_button(cx);
        let sync = self.branch_sync_text(cx);
        let titlebar_port = workspace.ports.first().map(|first| {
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
                        format!(":{} {} (by agent) — open in browser", lp.port, lp.process)
                    } else {
                        format!(":{} {} — open in browser", lp.port, lp.process)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            div()
                .id(("titlebar-port", port as usize))
                .block_mouse_except_scroll()
                .role(gpui_kit::Role::Button)
                .aria_label(format!("Open localhost port {port}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .h(px(24.))
                .px(px(7.))
                .rounded_full()
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .hover(|s| s.border_color(hsla(p.hairline_strong)))
                .cursor_pointer()
                .tooltip(tooltip(help))
                .on_click(move |_, _, cx| cx.open_url(&format!("http://localhost:{port}")))
                .child(div().size(px(6.)).rounded_full().bg(hsla(p.success)))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .font_features(tabular_figures())
                        .text_size(px(11.))
                        .text_color(hsla(p.text_secondary))
                        .child(label),
                )
        });
        let branch_part = (!workspace.branch.is_empty()).then(|| {
            div()
                .id("titlebar-branch")
                .role(gpui_kit::Role::Button)
                .aria_label(format!("Switch branch: {}", workspace.branch))
                .cursor_pointer()
                .flex()
                // The branch truncates before the workspace's name.
                .flex_shrink(10.)
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .h(px(22.))
                .px(px(3.))
                .rounded(px(metrics::RADIUS_SMALL))
                .hover(|s| s.bg(hsla(p.hover)))
                .tooltip(tooltip(with_shortcut("Switch branch", "switch_branch", cx)))
                .on_click(
                    cx.listener(|w, _, window, cx| w.run_command("switch_branch", window, cx)),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.))
                        .text_color(hsla(p.text_secondary))
                        .child(workspace.branch.clone()),
                )
                .children(sync.map(|sync| {
                    div()
                        .flex_none()
                        .font_family("JetBrains Mono")
                        .font_features(tabular_figures())
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(sync)
                }))
        });
        let breadcrumb_pill =
            div()
                .id("titlebar-breadcrumb")
                .block_mouse_except_scroll()
                .flex()
                .flex_shrink(1.)
                .items_center()
                .gap(px(2.))
                .h(px(28.))
                .px(px(6.))
                .max_w(px(260.))
                .min_w_0()
                .rounded(px(metrics::RADIUS))
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .hover(|s| s.border_color(hsla(p.hairline_strong)))
                .child(
                    div()
                        .id("titlebar-workspace")
                        .role(gpui_kit::Role::Button)
                        .aria_label(format!("Switch workspace: {}", workspace.name()))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .flex_shrink(1.)
                        .min_w(px(40.))
                        .h(px(22.))
                        .px(px(2.))
                        .rounded(px(metrics::RADIUS_SMALL))
                        .hover(|s| s.bg(hsla(p.hover)))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(p.text))
                        .tooltip(tooltip(with_shortcut(
                            "Switch workspace",
                            "switch_workspace",
                            cx,
                        )))
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.run_command("switch_workspace", window, cx)
                        }))
                        .child(icon(ws_icon, metrics::ICON, p.accent))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .child(workspace.name()),
                        ),
                )
                .when_some(branch_part, |d, branch| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(hsla(p.text_tertiary))
                            .child("/"),
                    )
                    .child(branch)
                });
        // Over the sidebar the leading part fills its width so tabs start
        // aligned with the main content column; when hidden, it hugs its content.
        let leading_width = sidebar_visible.then(|| self.sidebar_width(cx).max(220.));
        let leading_part = div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .overflow_hidden()
            .when_some(leading_width, |d, width| d.w(px(width)))
            .child(space(leading + 6.))
            .when_some(menu_button, |d, button| {
                d.child(div().flex_none().block_mouse_except_scroll().child(button))
                    .child(space(6.))
            })
            .child(
                icon_button(
                    "toggle-sidebar",
                    "panel-left",
                    with_shortcut("Toggle Sidebar", "toggle_sidebar", cx),
                    28.,
                    metrics::ICON,
                    sidebar_visible,
                    p,
                )
                .rounded(px(metrics::RADIUS))
                .block_mouse_except_scroll()
                .on_click(
                    cx.listener(|w, _, window, cx| w.run_command("toggle_sidebar", window, cx)),
                ),
            )
            .child(space(8.))
            .child(breadcrumb_pill)
            .when_some(titlebar_port, |d, pill| d.child(space(6.)).child(pill))
            // What's left of the sidebar's width, at least 8px of padding.
            .child(div().flex_1().min_w(px(8.)).h_full());
        let diff_pill = repo.filter(|r| r.changed > 0).map(|r| {
            let help = with_shortcut(
                &format!(
                    "Review {} changed file{}",
                    r.changed,
                    if r.changed == 1 { "" } else { "s" }
                ),
                "review_changes",
                cx,
            );
            div()
                .id("diff-pill")
                .block_mouse_except_scroll()
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .h(px(28.))
                .px(px(8.))
                .rounded(px(metrics::RADIUS))
                .bg(hsla(p.panel))
                .border_1()
                .border_color(hsla(p.hairline))
                .hover(|s| s.border_color(hsla(p.hairline_strong)))
                .font_family("JetBrains Mono")
                .font_features(tabular_figures())
                .text_size(px(12.))
                .role(gpui_kit::Role::Button)
                .aria_label(format!(
                    "Review changes: {} files, {} added, {} removed lines",
                    r.changed, r.added, r.removed
                ))
                .tooltip(tooltip(help))
                .on_click(
                    cx.listener(|w, _, window, cx| w.run_command("review_changes", window, cx)),
                )
                .child(icon("file-diff", metrics::ICON, p.text_secondary))
                .child(
                    div()
                        .text_color(hsla(p.text_secondary))
                        .child(r.changed.to_string()),
                )
                .when(r.added > 0 || r.removed == 0, |d| {
                    d.child(
                        div()
                            .text_color(hsla(p.success))
                            .child(format!("+{}", r.added)),
                    )
                })
                .when(r.removed > 0, |d| {
                    d.child(
                        div()
                            .text_color(hsla(p.danger))
                            .child(format!("-{}", r.removed)),
                    )
                })
                .into_any_element()
        });
        // In a narrow window the field is its icon alone, so the window's own
        // buttons after it aren't pushed out.
        let roomy = f32::from(crate::workbench::window_frame::visible(window).size.width)
            >= leading_width.unwrap_or(260.) + TITLEBAR_FULL_WIDTH;
        let palette_button = div()
            .id("search-field")
            .block_mouse_except_scroll()
            .cursor_pointer()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .h(px(28.))
            .when(roomy, |d| d.px(px(8.)))
            .when(!roomy, |d| d.w(px(28.)))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(p.panel))
            .border_1()
            .border_color(hsla(p.hairline))
            .hover(|s| {
                s.border_color(hsla(p.hairline_strong))
                    .text_color(hsla(p.text))
            })
            .text_size(px(12.))
            .text_color(hsla(p.text_secondary))
            .role(gpui_kit::Role::Button)
            .aria_label("Command Palette")
            .tooltip(tooltip(with_shortcut(
                "Command Palette",
                "command_palette",
                cx,
            )))
            .on_click(cx.listener(|w, _, window, cx| w.run_command("command_palette", window, cx)))
            .child(icon("search", metrics::ICON, p.text_tertiary))
            .when(roomy, |d| {
                d.child(div().whitespace_nowrap().child("Search or run a command"))
                    .child(
                        div()
                            .h(px(18.))
                            .px(px(5.))
                            .flex()
                            .items_center()
                            .rounded(px(metrics::RADIUS_SMALL))
                            .bg(hsla(p.raised))
                            .border_1()
                            .border_color(hsla(p.hairline))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(p.text_secondary))
                            .child(shortcut),
                    )
            })
            .into_any_element();
        // The window-level actions 6 apart; gaps fall through to the drag layer.
        let mut trailing = div().flex().flex_none().items_center().h_full();
        let agents = self.agents_button(cx).map(|btn| {
            div()
                .flex_none()
                .block_mouse_except_scroll()
                .child(btn)
                .into_any_element()
        });
        let actions = agents
            .into_iter()
            .chain(std::iter::once(palette_button))
            .chain(diff_pill);
        for (n, action) in actions.enumerate() {
            if n > 0 {
                trailing = trailing.child(space(6.));
            }
            trailing = trailing.child(action);
        }
        let tab_count = workspace.tabs.len();
        let tab_strip_fade = {
            let scroll = self.tab_scroll.clone();
            let chrome = p.chrome;
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    if tab_count == 0 {
                        return;
                    }
                    let strip = scroll.bounds();
                    let offset = scroll.offset().x;
                    let slack = px(1.);
                    let left_overflow = scroll
                        .bounds_for_item(0)
                        .is_some_and(|first| first.left() + offset < strip.left() - slack);
                    let right_overflow = scroll
                        .bounds_for_item(tab_count - 1)
                        .is_some_and(|last| last.right() + offset > strip.right() + slack);
                    const STEPS: [f32; 6] = [0.92, 0.72, 0.50, 0.30, 0.14, 0.05];
                    let step_w = px(3.);
                    if left_overflow {
                        for (i, &alpha) in STEPS.iter().enumerate() {
                            let b = gpui_kit::Bounds::new(
                                gpui_kit::point(
                                    bounds.origin.x + step_w * i as f32,
                                    bounds.origin.y,
                                ),
                                gpui_kit::size(step_w, bounds.size.height),
                            );
                            window.paint_quad(gpui_kit::fill(b, hsla(chrome.opacity(alpha))));
                        }
                    }
                    if right_overflow {
                        for (i, &alpha) in STEPS.iter().enumerate() {
                            let x = bounds.right() - step_w * (i as f32 + 1.);
                            let b = gpui_kit::Bounds::new(
                                gpui_kit::point(x, bounds.origin.y),
                                gpui_kit::size(step_w, bounds.size.height),
                            );
                            window.paint_quad(gpui_kit::fill(b, hsla(chrome.opacity(alpha))));
                        }
                    }
                },
            )
            .absolute()
            .inset_0()
        };
        let tab_list_button = (tab_count > 1).then(|| {
            use crate::ui::context_menu::DropdownMenuButton as _;
            use gpui_kit::component::button::{Button, ButtonVariants as _};
            use gpui_kit::component::Sizable as _;
            let workbench = cx.entity().downgrade();
            div().flex_none().block_mouse_except_scroll().child(
                Button::new("tab-list-menu")
                    .ghost()
                    .compact()
                    .xsmall()
                    .size(px(28.))
                    .rounded(px(metrics::RADIUS))
                    .tooltip("Show All Tabs")
                    .icon(gpui_kit::component::Icon::empty().path("icons/chevron-down.svg"))
                    .dropdown(move |_, cx| {
                        let mut menu = MenuSpec::new();
                        let Some(wb) = workbench.upgrade() else {
                            return menu;
                        };
                        let items: Vec<(usize, String, bool)> = {
                            let w = wb.read(cx);
                            let ws = w.workspace();
                            let paths: Vec<Option<std::path::PathBuf>> = ws
                                .tabs
                                .iter()
                                .map(|tab| {
                                    tab.focused_surface()
                                        .editor()
                                        .map(|e| e.read(cx).path.clone())
                                        .filter(|p| !p.as_os_str().is_empty())
                                })
                                .collect();
                            let refs: Vec<Option<&Path>> =
                                paths.iter().map(|p| p.as_deref()).collect();
                            let prefixes = impulse_kit::path_labels::disambiguate_paths(&refs);
                            ws.tabs
                                .iter()
                                .enumerate()
                                .map(|(idx, tab)| {
                                    let active = idx == ws.active;
                                    let dirty = tab.panes.values().any(|s| s.is_dirty(cx));
                                    let attention = !active && Self::tab_needs_attention(tab, cx);
                                    let base = surface_tab_title(tab.focused_surface(), cx);
                                    let name = match prefixes.get(idx).and_then(|p| p.as_deref()) {
                                        Some(dir) => format!("{dir}{base}"),
                                        None => base,
                                    };
                                    let label = if attention {
                                        format!("● {name}")
                                    } else if dirty {
                                        format!("• {name}")
                                    } else {
                                        name
                                    };
                                    (idx, label, active)
                                })
                                .collect()
                        };
                        for (idx, label, active) in items {
                            let wb = workbench.clone();
                            menu = menu.item_checked(label, active, move |window, cx| {
                                let _ = wb.update(cx, |w, cx| w.activate_tab(idx, window, cx));
                            });
                        }
                        let wb_pick = workbench.clone();
                        menu.separator().item("Search Tabs…", move |window, cx| {
                            let _ =
                                wb_pick.update(cx, |w, cx| w.run_command("switch_tab", window, cx));
                        })
                    }),
            )
        });
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(metrics::TITLEBAR_HEIGHT))
            .bg(hsla(p.chrome))
            .border_b_1()
            .border_color(hsla(p.hairline))
            // Full-bleed drag layer behind every control in the titlebar.
            .child(crate::workbench::window_frame::drag_region(window))
            .child(leading_part)
            // With `sidebar_tabs`, the sidebar lists the tabs while it's open.
            .when_some(tabs, |d, tabs| {
                let pane_drop_bg = hsla(p.accent.opacity(0.18));
                let pane_drop_border = hsla(p.accent.opacity(0.65));
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink(1.)
                        .min_w_0()
                        .child(
                            div()
                                .id("titlebar-tab-strip-drop")
                                .relative()
                                .flex()
                                .items_center()
                                .min_w_0()
                                .h(px(metrics::TAB_HEIGHT))
                                .rounded(px(metrics::RADIUS))
                                .drag_over::<crate::workbench::panes::DraggedPane>(
                                    move |style, _, _, _| {
                                        style
                                            .bg(pane_drop_bg)
                                            .border_1()
                                            .border_color(pane_drop_border)
                                    },
                                )
                                .on_drop(cx.listener(
                                    |w,
                                     dragged: &crate::workbench::panes::DraggedPane,
                                     window,
                                     cx| {
                                        w.extract_pane_to_tab(
                                            dragged.tab_id,
                                            dragged.pane_id,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .child(tabs)
                                .child(tab_strip_fade),
                        )
                        .child(space(4.))
                        .child(
                            icon_button(
                                "new-tab",
                                "plus",
                                with_shortcut("New Tab", "new_tab", cx),
                                28.,
                                metrics::ICON,
                                false,
                                p,
                            )
                            .rounded(px(metrics::RADIUS))
                            .block_mouse_except_scroll()
                            .on_click(
                                cx.listener(|w, _, window, cx| {
                                    w.run_command("new_tab", window, cx)
                                }),
                            ),
                        )
                        .children(tab_list_button)
                        // After the strip, so it's been laid out by then.
                        .child(self.active_tab_keeper(cx)),
                )
            })
            // Flexible drag region between tabs and trailing actions; also accepts
            // pane drops to extract a split pane into a new tab and tab drops to
            // move a tab to the end of the strip.
            .child(
                div()
                    .id("titlebar-extract-pane-drop")
                    .flex_1()
                    .min_w(px(8.))
                    .h_full()
                    .drag_over::<crate::workbench::panes::DraggedPane>({
                        let drop_bg = hsla(p.accent.opacity(0.14));
                        move |style, _, _, _| style.bg(drop_bg)
                    })
                    .on_drop(cx.listener(
                        |w, dragged: &crate::workbench::panes::DraggedPane, window, cx| {
                            w.extract_pane_to_tab(dragged.tab_id, dragged.pane_id, window, cx);
                        },
                    ))
                    .when(!tabs_in_sidebar && tab_count > 1, |d| {
                        let active_ws = self.active;
                        let last_index = tab_count.saturating_sub(1);
                        let has_unpinned = workspace.tabs.iter().any(|t| !t.pinned);
                        let drop_bg = hsla(p.selection);
                        let drop_accent = hsla(p.accent);
                        d.drag_over::<DraggedTab>(move |style, dragged, _, _| {
                            if dragged.ws != active_ws
                                || (dragged.pinned && has_unpinned)
                                || dragged.index >= last_index
                            {
                                return style;
                            }
                            style.bg(drop_bg).border_l_2().border_color(drop_accent)
                        })
                        .on_drop(cx.listener(
                            move |w, dragged: &DraggedTab, _, cx| {
                                if dragged.ws == active_ws {
                                    cx.stop_propagation();
                                    let end = w.workspace().tabs.len().saturating_sub(1);
                                    w.move_tab(dragged.index, end, cx);
                                }
                            },
                        ))
                    }),
            )
            .child(trailing)
            .children(crate::workbench::window_frame::controls(window, p))
            .child(space(8.))
    }

    /// Keeps the active tab in view as it or the strip changes size: a
    /// terminal's title comes after its tab, and makes it wider. Not once
    /// the user has scrolled the tab out of view.
    fn active_tab_keeper(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace();
        let active = workspace.active;
        let id = workspace.tabs.get(active).map(|tab| tab.id);
        let workbench = cx.entity().downgrade();
        let keep = move |workbench: &Workbench, cx: &mut Context<Workbench>| {
            let scroll = &workbench.tab_scroll;
            let (Some(id), Some(tab)) = (id, scroll.bounds_for_item(active)) else {
                return;
            };
            let strip = scroll.bounds();
            let strip = (f32::from(strip.left()), f32::from(strip.right()));
            let tab = (f32::from(tab.left()), f32::from(tab.right()));
            let offset = scroll.offset();
            let (seen, to) = keep_in_view(
                workbench.tab_seen.get(),
                id,
                strip,
                tab,
                f32::from(offset.x),
            );
            workbench.tab_seen.set(Some(seen));
            if let Some(x) = to {
                scroll.set_offset(gpui_kit::point(px(x), offset.y));
                workbench.refresh_part(parts::Part::Titlebar, cx);
            }
        };
        gpui_kit::canvas(
            move |_, window, cx| {
                // Drawn again a frame later, as the strip has been laid out.
                window.defer(cx, move |_, cx| {
                    let _ = workbench.update(cx, |workbench, cx| keep(workbench, cx));
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// Tabs listed inside the active workspace hero card tray, skipping any
    /// tab whose focused terminal is already shown as an agent row in the card.
    pub(crate) fn workspace_tab_rows(
        &self,
        index: usize,
        skip_terminals: &std::collections::HashSet<gpui_kit::EntityId>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = &self.palette;
        let workspace = &self.workspaces[index];
        let selected = index == self.active;
        let id = workspace.id;
        let tabs_in_sidebar = self.tabs_in_sidebar(cx);
        let ws_paths: Vec<Option<std::path::PathBuf>> = workspace
            .tabs
            .iter()
            .map(|tab| {
                tab.focused_surface()
                    .editor()
                    .map(|e| e.read(cx).path.clone())
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .collect();
        let ws_refs: Vec<Option<&Path>> = ws_paths.iter().map(|p| p.as_deref()).collect();
        let ws_disambig = impulse_kit::path_labels::disambiguate_paths(&ws_refs);
        let dragging_id = dragging_tab_id(cx);
        let workbench_weak = cx.entity().downgrade();
        let drop_color = hsla(p.selection);
        let drop_accent = hsla(p.accent);
        let mut rows = Vec::new();
        for (t, tab) in workspace.tabs.iter().enumerate() {
            let surface = tab.focused_surface();
            if let Some(term) = surface.terminal() {
                if skip_terminals.contains(&term.entity_id()) {
                    continue;
                }
            }
            let active_tab = selected && t == workspace.active;
            let tab_attention = Self::tab_needs_attention(tab, cx);
            let menu = self.tab_menu(index, t, cx);
            let title = surface_tab_title(surface, cx);
            let disambig = ws_disambig.get(t).cloned().flatten();
            let attention = !active_tab && tab_attention;
            let dirty = tab.panes.values().any(|s| s.is_dirty(cx));
            let panes = tab.panes.len();
            let tab_pinned = tab.pinned;
            let dragging_self = dragging_id == Some(tab.id);
            let drag_wb = workbench_weak.clone();
            let primary_help = ws_paths
                .get(t)
                .and_then(|p| p.as_ref())
                .map(|p| abbreviate_home(&p.to_string_lossy()))
                .unwrap_or_else(|| match &disambig {
                    Some(dir) => format!("{dir}{title}"),
                    None => title.clone(),
                });
            let help = std::iter::once(primary_help)
                .chain(
                    tab.preview
                        .then(|| "Preview: double-click to keep".to_string()),
                )
                .chain(
                    surface
                        .terminal()
                        .and_then(|term| term.read(cx).session_status.summary()),
                )
                .collect::<Vec<_>>()
                .join("\n");
            rows.push(
                div()
                    .id(("workspace-tab", tab.id))
                    .role(gpui_kit::Role::Tab)
                    .aria_label(title.clone())
                    .aria_selected(active_tab)
                    .group("workspace-tab")
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(WORKSPACE_TAB_ROW_HEIGHT))
                    .px(px(6.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(hsla(if active_tab { p.text } else { p.text_secondary }))
                    .when(dragging_self, |d| d.opacity(0.35))
                    .when(active_tab, |d| d.bg(hsla(p.raised)))
                    .when(!active_tab, |d| d.hover(|s| s.bg(hsla(p.hover))))
                    .tooltip(tooltip(help))
                    .on_drag(
                        DraggedTab {
                            ws: index,
                            index: t,
                            id: tab.id,
                            pinned: tab_pinned,
                            title: title.clone(),
                        },
                        move |dragged, _, _, cx| spawn_tab_drag_preview(&drag_wb, dragged, cx),
                    )
                    .drag_over::<DraggedTab>(move |style, dragged, _, _| {
                        if dragged.ws != index || dragged.index == t || dragged.pinned != tab_pinned
                        {
                            return style;
                        }
                        let style = style.bg(drop_color);
                        if dragged.index < t {
                            style.border_b_2().border_color(drop_accent)
                        } else {
                            style.border_t_2().border_color(drop_accent)
                        }
                    })
                    .on_drop(cx.listener(move |w, dragged: &DraggedTab, _, cx| {
                        if dragged.ws == index {
                            cx.stop_propagation();
                            w.move_tab_in(index, dragged.index, t, cx);
                        }
                    }))
                    .on_click(
                        cx.listener(move |w, event: &gpui_kit::ClickEvent, window, cx| {
                            if w.active != index {
                                w.workspaces[index].active = t;
                                w.activate_workspace(index, window, cx);
                            } else {
                                w.active = index;
                            }
                            if event.click_count() >= 2 {
                                w.keep_tab(t, cx);
                            }
                            w.activate_tab(t, window, cx);
                        }),
                    )
                    .child(self.tab_icon(
                        tab,
                        surface.icon(),
                        metrics::ICON_SMALL,
                        if active_tab {
                            p.accent
                        } else {
                            p.text_tertiary
                        },
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .when(tab.preview, |d| d.italic())
                            .when_some(disambig, |d, dir| {
                                d.child(
                                    div()
                                        .flex_shrink(3.)
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_start()
                                        .text_color(hsla(p.text_tertiary))
                                        .child(dir),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis_middle()
                                    .child(title.clone()),
                            ),
                    )
                    .when(panes > 1, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(2.))
                                .child(icon(
                                    if tab.zoomed.is_some() {
                                        "maximize-2"
                                    } else {
                                        "columns-2"
                                    },
                                    10.,
                                    p.text_tertiary,
                                ))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(10.))
                                        .text_color(hsla(p.text_tertiary))
                                        .child(panes.to_string()),
                                ),
                        )
                    })
                    .child(self.tab_close_slot(
                        ("workspace-tab-close", tab.id),
                        "workspace-tab",
                        &title,
                        10.,
                        6.,
                        (attention, dirty, tab.pinned),
                        cx.listener(move |w, _, window, cx| {
                            cx.stop_propagation();
                            w.active = index;
                            w.close_tab_at(t, window, cx)
                        }),
                    ))
                    .right_click_menu(menu)
                    .into_any_element(),
            );
        }
        if tabs_in_sidebar && selected {
            rows.push(
                div()
                    .id(("workspace-new-tab", id))
                    .role(gpui_kit::Role::Button)
                    .aria_label("New Tab")
                    .group("workspace-new-tab")
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(metrics::ROW_HEIGHT))
                    .px(px(6.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.hover)))
                    .text_size(px(11.5))
                    .text_color(hsla(p.text_tertiary))
                    .tooltip(tooltip(with_shortcut("New Tab", "new_tab", cx)))
                    .on_click(cx.listener(|w, _, window, cx| w.run_command("new_tab", window, cx)))
                    .child(icon("plus", metrics::ICON_SMALL, p.text_tertiary))
                    .child("New Tab")
                    .into_any_element(),
            );
        }
        rows
    }

    /// One row of the file tree.
    fn tree_row(
        &self,
        row: &TreeRow,
        index: usize,
        open_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let ignored = KitRgba::from_hex(&self.theme.git_ignored);
        let workspace = self.workspace();
        let row = row.clone();
        let expanded = workspace.expanded_dirs.contains(&row.path);
        // Swift's FlatFileRowView: the open file in the accent, the tree's
        // selection (the last click) faintly when it's another row.
        let active = !row.is_dir && open_path == Some(row.path.as_path());
        let tree_selected = self.tree_selection.as_deref() == Some(row.path.as_path());
        let selected = self.tree_selection.as_deref().or(open_path) == Some(row.path.as_path());
        let ink = if p.is_light {
            KitRgba::BLACK
        } else {
            KitRgba::WHITE
        };
        let path = row.path.clone();
        let is_dir = row.is_dir;
        let dragging_self = crate::workbench::file_tree_actions::is_dragging_path(&row.path, cx);
        let status = self.git.tree_status(&row.path, p, ignored, cx);
        let menu = self.tree_menu(row.path.clone(), row.is_dir, cx);
        let row_element =
            div()
                .id(("file", index))
                .relative()
                .role(gpui_kit::Role::TreeItem)
                .aria_label(row.name.clone())
                .aria_level(row.depth + 1)
                .aria_selected(selected)
                .when(row.is_dir, |d| d.aria_expanded(expanded))
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .w_full()
                .pl(px(8. + 16. * row.depth as f32))
                .pr(px(8.))
                .rounded(px(5.))
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .text_size(px(13.))
                .when(dragging_self, |d| d.opacity(0.35))
                .map(|d| match (active, tree_selected) {
                    (true, _) => d.bg(hsla(p.raised)).child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(2.))
                            .bottom(px(2.))
                            .w(px(2.))
                            .rounded_full()
                            .bg(hsla(p.accent)),
                    ),
                    (false, true) => d.bg(hsla(ink.opacity(0.08))),
                    (false, false) => d.hover(|style| style.bg(hsla(p.hover))),
                })
                .on_click(
                    cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                        this.tree_selection = Some(path.clone());
                        if is_dir {
                            this.toggle_dir(path.clone(), cx);
                        } else if event.modifiers().alt {
                            // ⌥-click: beside the current tab, as Swift's
                            // tree opens it.
                            this.open_beside(&path, window, cx);
                        } else if event.click_count() >= 2 {
                            // The second click of a double-click keeps the
                            // preview.
                            this.open_file(&path, window, cx);
                        } else {
                            this.preview_file(&path, window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(if row.is_dir {
                            icon(
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                metrics::ICON_SMALL,
                                p.text_tertiary,
                            )
                            .into_any_element()
                        } else {
                            div().into_any_element()
                        }),
                )
                .child(
                    gpui_kit::img(crate::settings::file_icons::icon_path(
                        &row.name, row.is_dir, expanded,
                    ))
                    .size(px(16.))
                    .flex_none()
                    // Right after the chevron, as Swift's row has it.
                    .ml(px(-6.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .when_some(status, |d, (_, color)| d.text_color(hsla(color)))
                        .child(row.name),
                )
                .children(status.filter(|(letter, _)| !letter.is_empty()).map(
                    |(letter, color)| {
                        div()
                            .flex_none()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla(color))
                            .child(letter)
                    },
                ));
        let (drag_path, hover_target, drop_target, external_target) = (
            row.path.clone(),
            row.path.clone(),
            row.path.clone(),
            row.path.clone(),
        );
        let drag_name = row
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let drag_wb = cx.entity().downgrade();
        let row_element = row_element
            .on_drag(
                crate::workbench::file_tree_actions::DraggedPath(drag_path),
                move |dragged, _, _, cx| {
                    crate::workbench::file_tree_actions::set_dragging_path(Some(dragged.0.clone()));
                    let palette = drag_wb
                        .upgrade()
                        .map(|w| w.read(cx).palette.clone())
                        .unwrap_or_else(|| crate::ui::alert::palette(cx));
                    cx.new(|_| {
                        crate::workbench::file_tree_actions::TreeDragPreview::new(
                            drag_name.clone(),
                            is_dir,
                            expanded,
                            palette,
                        )
                    })
                },
            )
            // Only a valid target folder lights up as a drop target.
            .when(is_dir, |d| {
                let target_bg = hsla(p.accent.opacity(0.24));
                let target_border = hsla(p.accent.opacity(0.65));
                d.drag_over::<crate::workbench::file_tree_actions::DraggedPath>(
                    move |style, dragged, _, _| {
                        if !crate::workbench::file_tree_actions::can_drop_path_on_dir(
                            &dragged.0,
                            &hover_target,
                        ) {
                            return style;
                        }
                        style.bg(target_bg).border_color(target_border)
                    },
                )
                .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| {
                    style.bg(target_bg).border_color(target_border)
                })
            })
            .on_drop(cx.listener(
                move |this,
                      dragged: &crate::workbench::file_tree_actions::DraggedPath,
                      window,
                      cx| {
                    cx.stop_propagation();
                    this.tree_drop(vec![dragged.0.clone()], &drop_target, window, cx)
                },
            ))
            .on_drop(
                cx.listener(move |this, paths: &gpui_kit::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    this.tree_drop(paths.paths().to_vec(), &external_target, window, cx)
                }),
            );
        // The list lays out each row on its own, so it would shrink to its
        // content without a full-width wrapper.
        div()
            .w_full()
            .child(row_element.right_click_menu(menu))
            .into_any_element()
    }

    /// Keep the Files drawer filter placeholder in sync with the active workspace.
    pub(crate) fn sync_files_filter_placeholder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.workspace().name();
        if self.files_filter_workspace != name {
            self.files_filter_workspace = name.clone();
            let placeholder = format!("Filter files in {name}...");
            let files_filter = self.files_filter.clone();
            window.defer(cx, move |window, cx| {
                files_filter.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
            });
        }
    }

    /// Next tick delay for an elapsed duration: 1s while under 60s, otherwise
    /// wait until the next whole-minute boundary.
    fn elapsed_step_delay(secs: u64) -> std::time::Duration {
        let wait = if secs < 60 {
            1
        } else {
            (60 - (secs % 60)).max(1)
        };
        std::time::Duration::from_secs(wait)
    }

    /// Per-part next elapsed-label tick delays `(workspaces, titlebar, status_bar)`
    /// across visible chrome parts that render live durations.
    fn next_elapsed_part_delays(
        &self,
        cx: &gpui_kit::App,
    ) -> (
        Option<std::time::Duration>,
        Option<std::time::Duration>,
        Option<std::time::Duration>,
    ) {
        use impulse_kit::agents::state_machine::AgentState;
        let min_delay = |acc: Option<std::time::Duration>, d: std::time::Duration| {
            Some(acc.map_or(d, |a| a.min(d)))
        };

        let mut workspaces_delay = None;
        if self.sidebar_shown && self.panel == SidebarPanel::Workspaces {
            for ws in &self.workspaces {
                for surface in ws.all_surfaces() {
                    let Some(terminal) = surface.terminal() else {
                        continue;
                    };
                    let t = terminal.read(cx);
                    if t.agent.agent.is_some() && t.agent.machine.state() == AgentState::Working {
                        let d =
                            Self::elapsed_step_delay(t.agent.machine.since().elapsed().as_secs());
                        workspaces_delay = min_delay(workspaces_delay, d);
                    }
                }
            }
        }

        let mut titlebar_delay = None;
        if !self.tabs_in_sidebar(cx) {
            for tab in &self.workspace().tabs {
                if let Some(secs) = Self::tab_working_elapsed(tab, cx) {
                    let d = Self::elapsed_step_delay(secs);
                    titlebar_delay = min_delay(titlebar_delay, d);
                }
            }
        }

        let status_bar_delay =
            self.focused_surface()
                .and_then(Surface::terminal)
                .and_then(|terminal| {
                    let t = terminal.read(cx);
                    t.agent.agent.as_ref()?;
                    let state = t.agent.machine.state();
                    matches!(state, AgentState::Working | AgentState::Done).then(|| {
                        Self::elapsed_step_delay(t.agent.machine.since().elapsed().as_secs())
                    })
                });

        (workspaces_delay, titlebar_delay, status_bar_delay)
    }

    /// Keep live elapsed durations ticking across `Part::Workspaces`,
    /// `Part::Titlebar` (working agent tabs), and `Part::StatusBar` (focused
    /// Working/Done agent) while visible and window-active.
    pub(crate) fn sync_workspaces_elapsed_tick(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(debug_assertions)]
        if crate::debug_snapshot::checks_kept() {
            self.workspaces_elapsed_tick = None;
            self.elapsed_tick_deadline = None;
            return;
        }
        if !window.is_window_active() {
            self.workspaces_elapsed_tick = None;
            self.elapsed_tick_deadline = None;
            return;
        }
        let delays = self.next_elapsed_part_delays(cx);
        let earliest = [delays.0, delays.1, delays.2].into_iter().flatten().min();
        let Some(mut delay) = earliest else {
            self.workspaces_elapsed_tick = None;
            self.elapsed_tick_deadline = None;
            return;
        };
        let now = std::time::Instant::now();
        let target = now + delay;
        if self.workspaces_elapsed_tick.is_some()
            && self
                .elapsed_tick_deadline
                .is_some_and(|existing| existing <= target)
        {
            return;
        }
        let mut due = (
            delays.0.map(|d| now + d),
            delays.1.map(|d| now + d),
            delays.2.map(|d| now + d),
        );
        self.elapsed_tick_deadline = Some(target);
        self.workspaces_elapsed_tick = Some(cx.spawn_in(window, async move |workbench, cx| loop {
            cx.background_executor().timer(delay).await;
            let next = workbench.update_in(cx, |w, window, cx| {
                if !window.is_window_active() {
                    w.workspaces_elapsed_tick = None;
                    w.elapsed_tick_deadline = None;
                    return None;
                }
                let now = std::time::Instant::now();
                let next_delays = w.next_elapsed_part_delays(cx);
                let slack = std::time::Duration::from_millis(50);
                if next_delays.0.is_some() && due.0.is_some_and(|t| now + slack >= t) {
                    w.refresh_part(Part::Workspaces, cx);
                }
                if next_delays.1.is_some() && due.1.is_some_and(|t| now + slack >= t) {
                    w.refresh_part(Part::Titlebar, cx);
                }
                if next_delays.2.is_some() && due.2.is_some_and(|t| now + slack >= t) {
                    w.refresh_part(Part::StatusBar, cx);
                }
                let next_due = (
                    next_delays.0.map(|d| match due.0 {
                        Some(t) if now + slack < t => t,
                        _ => now + d,
                    }),
                    next_delays.1.map(|d| match due.1 {
                        Some(t) if now + slack < t => t,
                        _ => now + d,
                    }),
                    next_delays.2.map(|d| match due.2 {
                        Some(t) if now + slack < t => t,
                        _ => now + d,
                    }),
                );
                let next_earliest = [next_due.0, next_due.1, next_due.2]
                    .into_iter()
                    .flatten()
                    .min();
                match next_earliest {
                    Some(deadline) => {
                        w.elapsed_tick_deadline = Some(deadline);
                        Some((
                            deadline
                                .saturating_duration_since(now)
                                .max(std::time::Duration::from_millis(50)),
                            next_due,
                        ))
                    }
                    None => {
                        w.workspaces_elapsed_tick = None;
                        w.elapsed_tick_deadline = None;
                        None
                    }
                }
            });
            match next {
                Ok(Some((d, next_due))) => {
                    delay = d;
                    due = next_due;
                }
                _ => break,
            }
        }));
    }

    /// Far-left `40px` vertical Activity Rail (`p.chrome` bg, `1px` right `p.hairline`).
    pub(crate) fn activity_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let changed = self
            .git
            .active
            .as_ref()
            .and_then(|repo| repo.read(cx).snapshot.as_ref())
            .map(|snap| snap.changed_file_count())
            .or_else(|| {
                crate::git::repository_state::RepositoryStore::summary(&self.tree_root(cx), cx)
                    .map(|r| r.changed)
            })
            .unwrap_or(0);
        let waiting = self.agent_counts(cx).needs_you();

        let rail_btn = |id: &'static str,
                        icon_name: &'static str,
                        help: String,
                        active: bool,
                        badge: Option<(String, KitRgba, KitRgba, bool)>| {
            div()
                .id(id)
                .role(gpui_kit::Role::Button)
                .aria_label(help.clone())
                .aria_selected(active)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(metrics::RADIUS))
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(hsla(p.raised))
                        .border_1()
                        .border_color(hsla(p.hairline))
                })
                .when(!active, |d| d.hover(|s| s.bg(hsla(p.hover))))
                .tooltip(tooltip(help))
                .child(icon(
                    icon_name,
                    15.,
                    if active { p.accent } else { p.text_secondary },
                ))
                .when_some(badge, |d, (text, bg, fg, bordered)| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .right(px(-4.))
                            .min_w(px(14.))
                            .h(px(14.))
                            .px(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(hsla(bg))
                            .when(bordered, |b| b.border_1().border_color(hsla(p.hairline)))
                            .font_family("JetBrains Mono")
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla(fg))
                            .child(text),
                    )
                })
        };

        let changes_badge = format_rail_badge(changed).map(|text| (text, p.raised, p.text, true));
        let waiting_badge =
            format_rail_badge(waiting).map(|text| (text, p.attention, p.text_on_accent, false));
        let changes_help = if changed > 0 {
            rail_tooltip(
                &format!(
                    "Git Changes — {changed} changed file{}",
                    if changed == 1 { "" } else { "s" }
                ),
                3,
                "show_changes",
                cx,
            )
        } else {
            rail_tooltip("Git Changes", 3, "show_changes", cx)
        };
        let activity_help = if waiting > 0 {
            rail_tooltip(
                &format!("Agent Activity — {waiting} waiting"),
                6,
                "agent_activity",
                cx,
            )
        } else {
            rail_tooltip("Agent Activity", 6, "agent_activity", cx)
        };

        div()
            .flex()
            .flex_col()
            .justify_between()
            .items_center()
            .size_full()
            .py(px(6.))
            .bg(hsla(p.chrome))
            .border_r_1()
            .border_color(hsla(p.hairline))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        rail_btn(
                            "rail-workspaces",
                            "layers",
                            rail_tooltip("Workspaces & Tasks", 1, "show_workspaces", cx),
                            self.panel == SidebarPanel::Workspaces,
                            None,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(1, window, cx);
                        })),
                    )
                    .child(
                        rail_btn(
                            "rail-files",
                            "folder-tree",
                            rail_tooltip("Files", 2, "show_files", cx),
                            self.panel == SidebarPanel::Files,
                            None,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(2, window, cx);
                        })),
                    )
                    .child(
                        rail_btn(
                            "rail-changes",
                            "git-branch",
                            changes_help,
                            self.panel == SidebarPanel::Changes,
                            changes_badge,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(3, window, cx);
                        })),
                    )
                    .child(
                        rail_btn(
                            "rail-history",
                            "history",
                            rail_tooltip("Git History", 4, "show_history", cx),
                            self.panel == SidebarPanel::History,
                            None,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(4, window, cx);
                        })),
                    )
                    .child(
                        rail_btn(
                            "rail-search",
                            "search",
                            rail_tooltip("Search", 5, "project_search", cx),
                            self.panel == SidebarPanel::Search,
                            None,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(5, window, cx);
                        })),
                    )
                    .child({
                        let place = self.activity.rail_button.clone();
                        rail_btn(
                            "rail-activity",
                            "bot",
                            activity_help,
                            self.panel == SidebarPanel::Activity,
                            waiting_badge,
                        )
                        // The keyboard stays where it is until the view takes
                        // it, so toggling Agent Activity back off returns focus.
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                            window.prevent_default()
                        })
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.click_sidebar_rail(6, window, cx);
                        }))
                        .child(
                            gpui_kit::canvas(
                                move |bounds, _, _| place.set(bounds),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                    }),
            )
            .child(
                div()
                    .id("rail-settings")
                    .role(gpui_kit::Role::Button)
                    .aria_label("Settings")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded(px(metrics::RADIUS))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(p.hover)))
                    .tooltip(tooltip(with_shortcut("Settings", "open_settings", cx)))
                    .on_click(
                        cx.listener(|w, _, window, cx| w.run_command("open_settings", window, cx)),
                    )
                    .child(icon("settings", 15., p.text_tertiary)),
            )
    }

    /// Dispatches `Part::Workspaces` between the Workspaces drawer
    /// and the Activity Workspaces scope drawer.
    pub(crate) fn workspaces_or_activity_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.panel {
            SidebarPanel::Activity => self.activity_scope_drawer(cx),
            _ => self.workspaces_drawer(cx),
        }
    }

    /// Compact Agent & App Context Footer shown at the bottom of the Files,
    /// History, and Search drawers.
    fn context_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut all_ports: Vec<(String, u16, String, bool)> = Vec::new();
        let active_ws = self.workspace();
        let active_name = active_ws.name();
        for lp in &active_ws.ports {
            all_ports.push((
                active_name.clone(),
                lp.port,
                lp.process.clone(),
                active_ws.is_agent_port(lp.port),
            ));
        }
        for (idx, ws) in self.workspaces.iter().enumerate() {
            if idx == self.active {
                continue;
            }
            let ws_name = ws.name();
            for lp in &ws.ports {
                all_ports.push((
                    ws_name.clone(),
                    lp.port,
                    lp.process.clone(),
                    ws.is_agent_port(lp.port),
                ));
            }
        }
        let worktree_tasks = self.workspaces.iter().filter(|w| w.task.is_task).count();
        let counts = self.agent_counts(cx);
        let active_tasks = worktree_tasks.max(counts.working + counts.needs_you());
        let waiting = counts.needs_you();

        let mut left = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .text_size(px(11.))
            .text_color(hsla(p.text_secondary));

        let mut has_left = false;
        if let Some((_, port, _, by_agent)) = all_ports.first() {
            has_left = true;
            let port = *port;
            let by_agent = *by_agent;
            let extra = all_ports.len().saturating_sub(1);
            let label = if extra > 0 {
                format!(":{port} +{extra}")
            } else {
                format!(":{port}")
            };
            let help = all_ports
                .iter()
                .map(|(ws_name, lp_port, process, is_agent)| {
                    let agent_note = if *is_agent { " (by agent)" } else { "" };
                    format!(":{lp_port} {process}{agent_note} · {ws_name} — open in browser")
                })
                .collect::<Vec<_>>()
                .join("\n");
            left = left.child(
                div()
                    .id("context-footer-port")
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("Open localhost port {port}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.text_color(hsla(p.text)))
                    .tooltip(tooltip(help))
                    .on_click(move |_, _, cx| cx.open_url(&format!("http://localhost:{port}")))
                    .child(div().size(px(6.)).rounded_full().bg(hsla(p.success)))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.5))
                            .child(label),
                    )
                    .when(by_agent && extra == 0, |d| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(hsla(p.text_tertiary))
                                .child("by agent"),
                        )
                    }),
            );
        }
        if active_tasks > 0 {
            if has_left {
                left = left.child(div().text_color(hsla(p.text_tertiary)).child("·"));
            }
            has_left = true;
            left = left.child(
                div()
                    .id("context-footer-tasks")
                    .role(gpui_kit::Role::Button)
                    .aria_label("Show Workspaces & Tasks")
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .hover(|s| s.text_color(hsla(p.text)))
                    .tooltip(tooltip(with_shortcut(
                        "Show Workspaces & Tasks",
                        "show_workspaces",
                        cx,
                    )))
                    .on_click(cx.listener(|w, _, window, cx| {
                        w.open_sidebar_panel(SidebarPanel::Workspaces, window, cx);
                    }))
                    .child(format!(
                        "{active_tasks} task{}",
                        if active_tasks == 1 { "" } else { "s" }
                    )),
            );
        }
        if !has_left && waiting == 0 {
            left = left.child(
                div()
                    .text_color(hsla(p.text_tertiary))
                    .child("No active apps"),
            );
        }

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .h(px(30.))
            .px(px(10.))
            .bg(hsla(p.chrome.opacity(0.60)))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .child(left)
            .when(waiting > 0, |d| {
                d.child(
                    div()
                        .id("context-footer-waiting")
                        .role(gpui_kit::Role::Button)
                        .aria_label(format!("{waiting} waiting, open Agent Activity"))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(18.))
                        .px(px(7.))
                        .rounded_full()
                        .bg(hsla(p.attention))
                        .hover(|s| s.bg(hsla(p.attention.opacity(0.85))))
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(p.text_on_accent))
                        .tooltip(tooltip("Jump to agents waiting for you"))
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.open_sidebar_panel(SidebarPanel::Activity, window, cx);
                        }))
                        .child(format!("{waiting} waiting")),
                )
            })
            .into_any_element()
    }

    /// The sidebar: far-left 40px Activity Rail + Dedicated Drawer (`p.panel` bg)
    /// + right-edge resize divider.
    pub(crate) fn sidebar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.panel == SidebarPanel::Search {
            let root = self.tree_root(cx).to_string_lossy().into_owned();
            if self.search.read(cx).root() != root {
                let search = self.search.clone();
                gpui_kit::App::defer(cx, move |cx| {
                    search.update(cx, |search, cx| search.set_root(root, cx));
                });
            }
        }
        if self.panel == SidebarPanel::History {
            let next_id = self.git.active.as_ref().map(gpui_kit::Entity::entity_id);
            if self.history_panel.read(cx).repo_id() != next_id {
                let repo = self.git.active.clone();
                let history = self.history_panel.clone();
                gpui_kit::App::defer(cx, move |cx| {
                    history.update(cx, |panel, cx| panel.sync_repo(repo, cx));
                });
            }
        }
        let p = &self.palette;
        let rail = self.chrome_part(
            Part::ActivityRail,
            |s| s.w(px(metrics::ACTIVITY_RAIL_WIDTH)).flex_none().h_full(),
            window,
            cx,
        );
        let drawer_body: AnyElement = match self.panel {
            SidebarPanel::Workspaces | SidebarPanel::Activity => self.chrome_part(
                Part::Workspaces,
                |s| s.w_full().flex_1().min_h_0(),
                window,
                cx,
            ),
            SidebarPanel::Files | SidebarPanel::Changes => {
                self.chrome_part(Part::Panel, |s| s.w_full().flex_1().min_h_0(), window, cx)
            }
            SidebarPanel::History => div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.history_panel.clone()),
                )
                .child(self.chrome_part(
                    Part::ContextFooter,
                    |s| s.w_full().flex_none(),
                    window,
                    cx,
                ))
                .into_any_element(),
            SidebarPanel::Search => div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.search.clone()),
                )
                .child(self.chrome_part(
                    Part::ContextFooter,
                    |s| s.w_full().flex_none(),
                    window,
                    cx,
                ))
                .into_any_element(),
        };
        div()
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            .w(px(self.sidebar_width(cx)))
            .h_full()
            .bg(hsla(p.panel))
            .border_r_1()
            .border_color(hsla(p.hairline))
            .child(rail)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(hsla(p.panel))
                    .overflow_hidden()
                    .child(drawer_body),
            )
            .child(self.sidebar_divider(cx))
    }

    /// Enhanced Files Drawer: 36px header (`FILES` + workspace badge pill + 4
    /// tree actions), live file-tree filter input, virtualized tree, and
    /// Compact Agent & App Context Footer.
    pub(crate) fn files_drawer(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette.clone();
        let root = self.tree_root(cx);
        let ws_name = self.workspace().name();
        let (new_file_root, new_folder_root) = (root.clone(), root);
        let tree_action = |id: &'static str, name: &'static str, help: &'static str| {
            icon_button(id, name, help, 22., 13., false, &p)
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(metrics::DRAWER_HEADER_HEIGHT))
            .px(px(10.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .child(
                tracked("FILES")
                    .flex_none()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(p.text_tertiary)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .max_w(px(100.))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(metrics::RADIUS_SMALL))
                    .bg(hsla(p.raised))
                    .border_1()
                    .border_color(hsla(p.hairline))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.5))
                    .text_color(hsla(p.text_secondary))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(ws_name),
            )
            .child(div().flex_1().min_w(px(4.)))
            .child(
                tree_action("files-new-file", "file-plus", "New File").on_click(cx.listener(
                    move |w, _, window, cx| w.tree_new(&new_file_root, false, window, cx),
                )),
            )
            .child(
                tree_action("files-new-folder", "folder-plus", "New Folder").on_click(cx.listener(
                    move |w, _, window, cx| w.tree_new(&new_folder_root, true, window, cx),
                )),
            )
            .child(
                tree_action("files-collapse", "chevrons-down-up", "Collapse All Folders").on_click(
                    cx.listener(|w, _, _, cx| w.change_open_folders(|open| open.clear(), cx)),
                ),
            )
            .child(
                tree_action("files-refresh", "refresh-cw", "Refresh File Tree")
                    .on_click(cx.listener(|w, _, _, cx| w.reload_tree(cx))),
            );
        let filter_bar = div()
            .flex_none()
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(hsla(p.hairline))
            .capture_key_down(
                cx.listener(|w, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                        if !w.files_filter.read(cx).value().is_empty() {
                            w.files_filter
                                .update(cx, |state, cx| state.clean(window, cx));
                        } else {
                            w.focus_active(window, cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .child(drawer_filter_input(
                "files-filter-clear",
                &self.files_filter,
                &p,
                window,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(hsla(p.panel))
            .child(header)
            .child(filter_bar)
            .child(self.files_panel(cx))
            .child(self.context_footer(cx))
    }

    /// The file tree (filtered live by `files_filter`).
    fn files_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.filtered_tree_rows(cx);
        let empty = rows.is_empty();
        let has_query = !self.files_filter.read(cx).value().trim().is_empty();
        let root = self.tree_root(cx);
        let p = &self.palette;
        let (root_hover, root_drop, root_external) = (root.clone(), root.clone(), root);
        let root_drop_bg = hsla(p.accent.opacity(0.08));
        let root_drop_border = hsla(p.accent.opacity(0.50));
        div()
            .id("files")
            .track_focus(&self.tree_focus)
            .on_key_down(cx.listener(Self::tree_key))
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .rounded(px(metrics::RADIUS_SMALL))
            .drag_over::<crate::workbench::file_tree_actions::DraggedPath>(
                move |style, dragged, _, _| {
                    if !crate::workbench::file_tree_actions::can_drop_path_on_dir(
                        &dragged.0,
                        &root_hover,
                    ) {
                        return style;
                    }
                    style.bg(root_drop_bg).border_color(root_drop_border)
                },
            )
            .drag_over::<gpui_kit::ExternalPaths>(move |style, _, _, _| {
                style.bg(root_drop_bg).border_color(root_drop_border)
            })
            .on_drop(cx.listener(
                move |this,
                      dragged: &crate::workbench::file_tree_actions::DraggedPath,
                      window,
                      cx| {
                    cx.stop_propagation();
                    this.tree_drop(vec![dragged.0.clone()], &root_drop, window, cx)
                },
            ))
            .on_drop(
                cx.listener(move |this, paths: &gpui_kit::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    this.tree_drop(paths.paths().to_vec(), &root_external, window, cx)
                }),
            )
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(empty && has_query, |d| {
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
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(hsla(p.text_secondary))
                                .child("No matching files"),
                        )
                        .child(
                            div()
                                .id("files-drawer-clear-empty")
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
                                    w.files_filter
                                        .update(cx, |state, cx| state.clean(window, cx));
                                }))
                                .child("Clear Filter"),
                        ),
                )
            })
            .when(empty && !has_query, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.))
                        .px(px(16.))
                        .child(icon("folder-open", 20., p.text_tertiary))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(p.text_secondary))
                                .child("Folder is empty"),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_tertiary))
                                .child("Create a file or drag items here"),
                        ),
                )
            })
            .when(!empty, |d| {
                d.child(
                    gpui_kit::uniform_list(
                        "file-rows",
                        rows.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let open_path = this.active_editor().map(|e| e.read(cx).path.clone());
                            range
                                .map(|index| {
                                    this.tree_row(&rows[index], index, open_path.as_deref(), cx)
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.tree_scroll)
                    .flex_1(),
                )
                .vertical_scrollbar(&self.tree_scroll)
            })
    }

    pub(crate) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let workspace = self.workspace();
        let mut left: Vec<AnyElement> = Vec::new();
        let mut right: Vec<AnyElement> = Vec::new();
        let sep = || {
            div()
                .flex_none()
                .text_color(hsla(p.hairline_strong))
                .child("|")
                .into_any_element()
        };
        let push_left_sep = |left: &mut Vec<AnyElement>| {
            if !left.is_empty() {
                left.push(sep());
            }
        };
        // The newest piece of language-server work still going: after the
        // cursor items, before the language or shell (Swift's order).
        let mut progress = self.lsp_progress.last().map(|(_, status)| {
            let help = std::iter::once(status.title.as_str())
                .chain(status.message.as_deref())
                .collect::<Vec<_>>()
                .join(" · ");
            status_item(
                "status-lsp-progress",
                None,
                &format!("{}: {help}", status.server),
                None,
                &p,
            )
            .child(match status.fraction {
                None => parts::ring_place(10., 1.4, p.text_secondary).unwrap_or_else(|| {
                    progress_ring(None, p.text_secondary, 10., 1.4, 0.).into_any_element()
                }),
                Some(fraction) => {
                    progress_ring(Some(fraction), p.text_secondary, 10., 1.4, 0.).into_any_element()
                }
            })
            .child(
                div()
                    .whitespace_nowrap()
                    .max_w(px(220.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(status.title.clone()),
            )
            .children(
                status
                    .fraction
                    .map(|f| format!("{}%", (f * 100.).round() as u32)),
            )
            .into_any_element()
        });
        let restricted_item = self.is_restricted().then(|| {
            status_button(
                "restricted",
                Some("shield-alert"),
                "Restricted: language servers, formatters on save and background fetch are off in this folder. Click to trust it.",
                Some(p.warning),
                &p,
            )
            .on_click(cx.listener(|w, _, window, cx| w.run_command("trust_folder", window, cx)))
            .child("Restricted")
            .into_any_element()
        });
        let mut problems_item = self.problems_status(cx);
        let is_terminal = matches!(self.focused_surface(), Some(Surface::Terminal(_)));
        if let Some(restricted) = restricted_item {
            left.push(restricted);
        }
        if !is_terminal {
            if let Some(problems) = problems_item.take() {
                push_left_sep(&mut left);
                left.push(problems);
            }
            for port in workspace.ports.iter().take(3) {
                let number = port.port;
                left.push(
                    status_button(
                        ("status-port", number as usize),
                        Some("globe"),
                        &format!(
                            "{} is listening on {number}: open in the browser",
                            port.process
                        ),
                        None,
                        &p,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&format!("http://localhost:{number}")))
                    .child(format!(":{number}"))
                    .into_any_element(),
                );
            }
            if workspace.ports.len() > 3 {
                let help = workspace.ports[3..]
                    .iter()
                    .map(|p| format!(":{} {}", p.port, p.process))
                    .collect::<Vec<_>>()
                    .join("\n");
                left.push(
                    status_item("status-more-ports", None, &help, None, &p)
                        .child(format!("+{}", workspace.ports.len() - 3))
                        .into_any_element(),
                );
            }
        }
        match self.focused_surface() {
            Some(Surface::Editor(editor_entity)) => {
                let editor_entity = editor_entity.clone();
                let editor = editor_entity.read(cx);
                let (line, column) = editor.cursor(cx);
                let use_spaces = editor.use_spaces;
                let tab_size = editor.tab_size;
                let line_ending = editor.line_ending;
                let display_language = editor.display_language.clone();
                let read_only = editor.read_only;
                let previewable = impulse_kit::markdown_preview::is_previewable_file(
                    &editor.path.to_string_lossy(),
                );
                let previewing = editor.preview.is_some();
                if let Some(status) = editor.vim_status(cx) {
                    right.push(
                        div()
                            .font_family("JetBrains Mono")
                            .child(status)
                            .into_any_element(),
                    );
                }
                if let Some(notice) = editor.notice.clone() {
                    right.push(
                        div()
                            .text_color(hsla(p.warning))
                            .child(notice)
                            .into_any_element(),
                    );
                }
                right.push(
                    status_button(
                        "status-line",
                        None,
                        &with_shortcut("Go to Line", "go_to_line", cx),
                        None,
                        &p,
                    )
                    .on_click(
                        cx.listener(|w, _, window, cx| w.run_command("go_to_line", window, cx)),
                    )
                    .child(format!("Ln {line}, Col {column}"))
                    .into_any_element(),
                );
                let indent = if use_spaces {
                    format!("Spaces: {tab_size}")
                } else {
                    format!("Tab Size: {tab_size}")
                };
                {
                    let weak = editor_entity.downgrade();
                    right.push(status_dropdown(
                        "status-indent",
                        None,
                        indent,
                        "Select Indentation",
                        &p,
                        move |_, _| {
                            let mut menu = MenuSpec::new();
                            let w1 = weak.clone();
                            menu = menu.item_checked(
                                "Indent Using Spaces",
                                use_spaces,
                                move |_, cx| {
                                    let _ = w1
                                        .update(cx, |e, cx| e.set_indentation(tab_size, true, cx));
                                },
                            );
                            let w2 = weak.clone();
                            menu = menu.item_checked(
                                "Indent Using Tabs",
                                !use_spaces,
                                move |_, cx| {
                                    let _ = w2
                                        .update(cx, |e, cx| e.set_indentation(tab_size, false, cx));
                                },
                            );
                            menu = menu.separator();
                            for width in [2usize, 4, 8] {
                                let w = weak.clone();
                                menu = menu.item_checked(
                                    format!("Tab Width: {width}"),
                                    tab_size == width,
                                    move |_, cx| {
                                        let _ = w.update(cx, |e, cx| {
                                            e.set_indentation(width, use_spaces, cx)
                                        });
                                    },
                                );
                            }
                            menu = menu.separator();
                            let w3 = weak.clone();
                            menu = menu.item_enabled(
                                "Convert Indentation to Spaces",
                                !read_only,
                                move |window, cx| {
                                    let _ = w3.update(cx, |e, cx| {
                                        e.convert_indentation_to_spaces(window, cx)
                                    });
                                },
                            );
                            let w4 = weak.clone();
                            menu = menu.item_enabled(
                                "Convert Indentation to Tabs",
                                !read_only,
                                move |window, cx| {
                                    let _ = w4.update(cx, |e, cx| {
                                        e.convert_indentation_to_tabs(window, cx)
                                    });
                                },
                            );
                            menu
                        },
                    ));
                }
                {
                    let weak = editor_entity.downgrade();
                    right.push(status_dropdown(
                        "status-eol",
                        None,
                        line_ending.label().to_string(),
                        "Select End of Line Sequence",
                        &p,
                        move |_, _| {
                            use impulse_kit::text_file::LineEnding;
                            let w_lf = weak.clone();
                            let w_crlf = weak.clone();
                            MenuSpec::new()
                                .entry(
                                    "LF",
                                    read_only,
                                    line_ending == LineEnding::Lf,
                                    std::rc::Rc::new(move |_, cx| {
                                        let _ = w_lf.update(cx, |e, cx| {
                                            e.set_line_ending(LineEnding::Lf, cx)
                                        });
                                    }),
                                )
                                .entry(
                                    "CRLF",
                                    read_only,
                                    line_ending == LineEnding::Crlf,
                                    std::rc::Rc::new(move |_, cx| {
                                        let _ = w_crlf.update(cx, |e, cx| {
                                            e.set_line_ending(LineEnding::Crlf, cx)
                                        });
                                    }),
                                )
                        },
                    ));
                }
                right.push(
                    status_item("status-encoding", None, "Encoding", None, &p)
                        .child("UTF-8")
                        .into_any_element(),
                );
                right.extend(progress.take());
                {
                    let weak = editor_entity.downgrade();
                    let current = display_language.clone();
                    right.push(status_dropdown(
                        "status-language",
                        Some("code"),
                        display_language,
                        "Select Language Mode",
                        &p,
                        move |_, _| {
                            let mut menu = MenuSpec::new();
                            for &(label, display_id, grammar_id) in
                                crate::editor::tab::LANGUAGE_MODES
                            {
                                let w = weak.clone();
                                menu = menu.item_checked(
                                    label,
                                    current == display_id,
                                    move |_, cx| {
                                        let _ = w.update(cx, |e, cx| {
                                            e.set_language_mode(display_id, grammar_id, cx)
                                        });
                                    },
                                );
                            }
                            menu
                        },
                    ));
                }
                if previewable {
                    right.push(
                        status_button(
                            "status-preview",
                            Some(if previewing { "eye-off" } else { "eye" }),
                            &with_shortcut(
                                if previewing {
                                    "Hide preview"
                                } else {
                                    "Show preview"
                                },
                                "toggle_markdown_preview",
                                cx,
                            ),
                            previewing.then_some(p.accent),
                            &p,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.run_command("toggle_markdown_preview", window, cx)
                        }))
                        .child("Preview")
                        .into_any_element(),
                    );
                }
            }
            Some(Surface::Terminal(terminal)) => {
                use impulse_kit::agents::state_machine::AgentState;
                let terminal_entity = terminal.clone();
                let (
                    cwd,
                    shell_name,
                    command_running,
                    active_agent,
                    pane_id,
                    elapsed,
                    awaiting_subagents,
                    running_subagents,
                    total_subagents,
                    status_message,
                ) = {
                    let t = terminal_entity.read(cx);
                    let active_agent = t
                        .agent
                        .state()
                        .filter(|s| *s != AgentState::Exited)
                        .and_then(|state| {
                            Some((t.agent.agent.as_ref()?.display_name.clone(), state))
                        });
                    let shell_name = if t.shell_name.is_empty() {
                        crate::workbench::workspace::shell_name()
                    } else {
                        t.shell_name.clone()
                    };
                    (
                        t.cwd.clone(),
                        shell_name,
                        t.command_running,
                        active_agent,
                        t.agent.id.clone(),
                        std::time::Instant::now()
                            .saturating_duration_since(t.agent.machine.since()),
                        t.agent.machine.awaiting_subagents(),
                        t.agent.subagents.running_count(),
                        t.agent.subagents.all().len(),
                        t.agent.status_message.clone(),
                    )
                };

                if let Some((agent_name, state)) = active_agent {
                    // Agent Terminal unified bottom bar.
                    let indicator = match state {
                        AgentState::Working => crate::agents::views::working_ring(10., 1.5, &p),
                        AgentState::NeedsInput => crate::agents::views::status_dot(8., p.attention),
                        AgentState::Done => crate::agents::views::status_dot(8., p.success),
                        AgentState::Idle | AgentState::Exited => {
                            crate::agents::views::status_dot(8., p.text_tertiary)
                        }
                    };
                    let status = if awaiting_subagents && running_subagents > 0 {
                        crate::agents::toolbelt::waiting_text(running_subagents, elapsed)
                    } else {
                        crate::agents::toolbelt::status_text(state, elapsed)
                    };
                    push_left_sep(&mut left);
                    left.push(
                        div()
                            .id("status-agent")
                            .flex()
                            .flex_shrink(1.)
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .whitespace_nowrap()
                            .child(indicator)
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.text))
                                    .child(agent_name),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(hsla(p.text_secondary))
                                    .child(status),
                            )
                            .when_some(status_message, |d, message| {
                                d.child(
                                    div()
                                        .flex_shrink(1.)
                                        .min_w_0()
                                        .max_w(px(220.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_color(hsla(p.text_tertiary))
                                        .child(message),
                                )
                            })
                            .into_any_element(),
                    );
                    if !cwd.is_empty() {
                        let copy_cwd = cwd.clone();
                        push_left_sep(&mut left);
                        left.push(
                            div()
                                .id("status-cwd")
                                .role(gpui_kit::Role::Button)
                                .aria_label(format!("Copy path {cwd}"))
                                .flex()
                                .flex_shrink(2.)
                                .min_w_0()
                                .items_center()
                                .gap(px(5.))
                                .h(px(24.))
                                .px(px(4.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .cursor_pointer()
                                .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                                .tooltip(tooltip(format!("Copy path: {cwd}")))
                                .on_click(cx.listener(move |w, _, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                        copy_cwd.clone(),
                                    ));
                                    w.set_notice("Copied path".into(), cx);
                                }))
                                .child(icon("folder", metrics::ICON_SMALL, p.text_tertiary))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.))
                                        .child(abbreviate_home(&cwd)),
                                )
                                .into_any_element(),
                        );
                    }
                    push_left_sep(&mut left);
                    left.push(
                        div()
                            .id("status-shell")
                            .flex()
                            .flex_none()
                            .items_center()
                            .whitespace_nowrap()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .text_color(hsla(p.text_secondary))
                            .tooltip(tooltip(format!("Shell: {shell_name}")))
                            .child(format!("›_ {shell_name}"))
                            .into_any_element(),
                    );

                    // Agent Terminal right-side action buttons.
                    right.extend(progress.take());
                    if let Some(sender) = crate::agents::messages::held_for_draft(&pane_id) {
                        let term_weak = terminal_entity.downgrade();
                        let pane = pane_id.clone();
                        right.push(
                            bottom_bar_button(
                                "status-message-waiting",
                                "inbox",
                                p.attention,
                                "Message waiting · Insert",
                                None,
                                format!(
                                    "A message from {sender} waits until you send or clear what you've typed. Insert types it after your text; press Return to send both."
                                ),
                                false,
                                true,
                                &p,
                            )
                            .on_click(move |_, _, cx| {
                                if let Some(term) = term_weak.upgrade() {
                                    term.update(cx, |view, cx| {
                                        crate::agents::messages::insert_held(&pane, view, cx);
                                    });
                                }
                            })
                            .into_any_element(),
                        );
                    }
                    if total_subagents > 0 {
                        let label = crate::agents::toolbelt::subagents_label(
                            running_subagents,
                            total_subagents,
                        );
                        let term_weak = terminal_entity.downgrade();
                        let wb_weak = cx.entity().downgrade();
                        right.push(bottom_bar_dropdown(
                            "status-subagents",
                            "bot",
                            p.text_secondary,
                            label,
                            "The subagents this agent started",
                            false,
                            true,
                            &p,
                            cx,
                            move |_, cx| {
                                let mut menu = MenuSpec::new();
                                let Some(term) = term_weak.upgrade() else {
                                    return menu;
                                };
                                for subagent in term.read(cx).agent.subagents.all() {
                                    let line = crate::agents::toolbelt::subagent_line(subagent);
                                    let worktree = subagent
                                        .worktree
                                        .as_ref()
                                        .filter(|folder| std::path::Path::new(folder).is_dir());
                                    let result = &subagent.result;
                                    if worktree.is_none() && result.is_none() {
                                        menu = menu.item_enabled(line, false, |_, _| {});
                                        continue;
                                    }
                                    let mut actions = MenuSpec::new();
                                    if let Some(folder) = worktree.cloned() {
                                        let wb = wb_weak.clone();
                                        actions =
                                            actions.item("Open Worktree", move |window, cx| {
                                                let _ = wb.update(cx, |w, cx| {
                                                    w.open_workspace(
                                                        std::path::Path::new(&folder),
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            });
                                    }
                                    if let Some(result) = result.clone() {
                                        actions = actions.item("Copy Report", move |_, cx| {
                                            cx.write_to_clipboard(
                                                gpui_kit::ClipboardItem::new_string(result.clone()),
                                            );
                                        });
                                    }
                                    menu = menu.submenu(line, actions);
                                }
                                menu
                            },
                        ));
                    }
                    let compose_hint = impulse_kit::keybindings::display_for(
                        "agent_composer",
                        &SettingsStore::get(cx).keybinding_overrides,
                        impulse_kit::keybindings::Platform::current(),
                    );
                    let compose_tip = match &compose_hint {
                        Some(hint) => format!("Open composer ({hint})"),
                        None => "Open composer".to_string(),
                    };
                    right.push(
                        bottom_bar_button(
                            "status-compose",
                            "message-square-plus",
                            p.accent,
                            "Compose",
                            compose_hint,
                            compose_tip,
                            true,
                            true,
                            &p,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.run_command("agent_composer", window, cx)
                        }))
                        .into_any_element(),
                    );
                    let has_turns = crate::agents::checkpoints::has_turns(&pane_id);
                    let review_term = terminal_entity.clone();
                    right.push(
                        bottom_bar_button(
                            "status-review-turn",
                            "git-compare",
                            p.text_secondary,
                            "Review Turn",
                            None,
                            if has_turns {
                                "Review files changed in the last turn"
                            } else {
                                "No turns recorded yet"
                            },
                            false,
                            has_turns,
                            &p,
                        )
                        .when(has_turns, |d| {
                            d.on_click(cx.listener(move |w, _, window, cx| {
                                w.review_agent_turn_at(review_term.clone(), None, window, cx)
                            }))
                        })
                        .into_any_element(),
                    );
                    let busy = matches!(state, AgentState::Working | AgentState::NeedsInput);
                    let turns_pane = pane_id.clone();
                    let turns_term = terminal_entity.downgrade();
                    let turns_wb = cx.entity().downgrade();
                    right.push(bottom_bar_dropdown(
                        "status-turns",
                        "history",
                        p.text_secondary,
                        "Turns",
                        if has_turns {
                            "Turns this agent took: review one, or restore the files to before it"
                        } else {
                            "No turns recorded yet"
                        },
                        false,
                        has_turns,
                        &p,
                        cx,
                        move |_, _| {
                            let turns = crate::agents::checkpoints::turns(&turns_pane);
                            if turns.is_empty() {
                                return MenuSpec::new().item_enabled(
                                    "No turns yet",
                                    false,
                                    |_, _| {},
                                );
                            }
                            let mut menu = MenuSpec::new();
                            for (index, turn) in turns.iter().enumerate().rev().take(12) {
                                let running =
                                    busy && index + 1 == turns.len() && turn.end.is_none();
                                let label = crate::agents::toolbelt::turn_label(
                                    index,
                                    turn.start.date,
                                    running,
                                );
                                let (wb_rev, term_rev) = (turns_wb.clone(), turns_term.clone());
                                let (wb_res, term_res) = (turns_wb.clone(), turns_term.clone());
                                menu = menu
                                    .separator()
                                    .item(format!("Review {label}"), move |window, cx| {
                                        if let Some(term) = term_rev.upgrade() {
                                            let _ = wb_rev.update(cx, |w, cx| {
                                                w.review_agent_turn_at(
                                                    term,
                                                    Some(index),
                                                    window,
                                                    cx,
                                                )
                                            });
                                        }
                                    })
                                    .item(
                                        format!("Restore Files to Before {label}…"),
                                        move |window, cx| {
                                            if let Some(term) = term_res.upgrade() {
                                                let _ = wb_res.update(cx, |w, cx| {
                                                    w.restore_agent_turn(term, index, window, cx)
                                                });
                                            }
                                        },
                                    );
                            }
                            menu
                        },
                    ));
                } else {
                    // Regular Terminal unified bottom bar.
                    ensure_installed_agents_scan(cx);
                    let shell_indicator = if command_running {
                        parts::ring_place(10., 1.5, p.working).unwrap_or_else(|| {
                            progress_ring(None, p.working, 10., 1.5, 0.).into_any_element()
                        })
                    } else {
                        crate::agents::views::status_dot(8., p.success)
                    };
                    let shell_state = if command_running {
                        "· running"
                    } else {
                        "· ready"
                    };
                    push_left_sep(&mut left);
                    left.push(
                        div()
                            .id("status-shell")
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .whitespace_nowrap()
                            .tooltip(tooltip(format!("Shell: {shell_name}")))
                            .child(shell_indicator)
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(p.text))
                                    .child(shell_name),
                            )
                            .child(div().text_color(hsla(p.text_secondary)).child(shell_state))
                            .into_any_element(),
                    );
                    if !cwd.is_empty() {
                        let copy_cwd = cwd.clone();
                        push_left_sep(&mut left);
                        left.push(
                            div()
                                .id("status-cwd")
                                .role(gpui_kit::Role::Button)
                                .aria_label(format!("Copy path {cwd}"))
                                .flex()
                                .flex_shrink(2.)
                                .min_w_0()
                                .items_center()
                                .gap(px(5.))
                                .h(px(24.))
                                .px(px(4.))
                                .rounded(px(metrics::RADIUS_SMALL))
                                .cursor_pointer()
                                .hover(|s| s.text_color(hsla(p.text)).bg(hsla(p.hover)))
                                .tooltip(tooltip(format!("Copy path: {cwd}")))
                                .on_click(cx.listener(move |w, _, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                        copy_cwd.clone(),
                                    ));
                                    w.set_notice("Copied path".into(), cx);
                                }))
                                .child(icon("folder", metrics::ICON_SMALL, p.text_tertiary))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.))
                                        .child(abbreviate_home(&cwd)),
                                )
                                .child(icon("copy", 10.5, p.text_tertiary))
                                .into_any_element(),
                        );
                    }

                    // Regular Terminal right-side action buttons.
                    right.extend(progress.take());
                    right.push(
                        bottom_bar_button(
                            "status-split",
                            "columns-2",
                            p.text_secondary,
                            "Split",
                            None,
                            with_shortcut("Split Right", "split_right", cx),
                            false,
                            true,
                            &p,
                        )
                        .on_click(
                            cx.listener(|w, _, window, cx| {
                                w.run_command("split_right", window, cx)
                            }),
                        )
                        .into_any_element(),
                    );
                    right.push(
                        bottom_bar_button(
                            "status-history",
                            "history",
                            p.text_secondary,
                            "History",
                            None,
                            with_shortcut("Command History", "command_history", cx),
                            false,
                            true,
                            &p,
                        )
                        .on_click(cx.listener(|w, _, window, cx| {
                            w.run_command("command_history", window, cx)
                        }))
                        .into_any_element(),
                    );
                    let wb_start = cx.entity().downgrade();
                    right.push(bottom_bar_dropdown(
                        "status-start-agent",
                        "bot",
                        p.accent,
                        "Start Agent",
                        "Start a coding agent in this terminal",
                        true,
                        true,
                        &p,
                        cx,
                        move |_, _| {
                            let mut menu = MenuSpec::new();
                            let installed = installed_agents_cached();
                            if installed.is_empty() {
                                menu = menu.item_enabled(
                                    "No coding agents found on PATH",
                                    false,
                                    |_, _| {},
                                );
                            } else {
                                for (display_name, cmd) in installed {
                                    let wb = wb_start.clone();
                                    let cmd = cmd.clone();
                                    menu = menu.item(display_name.clone(), move |window, cx| {
                                        let _ = wb.update(cx, |w, cx| {
                                            if let Some(terminal) = w.active_terminal().cloned() {
                                                if terminal.read(cx).at_prompt() {
                                                    terminal.update(cx, |t, cx| {
                                                        t.run_checked(cmd.clone(), false, cx);
                                                        t.focus(window, cx);
                                                    });
                                                    return;
                                                }
                                            }
                                            let dir = w.current_directory(cx);
                                            let terminal =
                                                w.new_terminal(dir, vec![cmd.clone()], window, cx);
                                            let active = w.active;
                                            w.add_tab(active, terminal, window, cx);
                                        });
                                    });
                                }
                            }
                            let wb_task = wb_start.clone();
                            let wb_hooks = wb_start.clone();
                            menu.separator()
                                .item("New Agent Task…", move |window, cx| {
                                    let _ = wb_task
                                        .update(cx, |w, cx| w.run_command("new_task", window, cx));
                                })
                                .item("Agent Hooks…", move |window, cx| {
                                    let _ = wb_hooks.update(cx, |w, cx| {
                                        w.run_command("agent_hooks", window, cx)
                                    });
                                })
                        },
                    ));
                }

                // Append Problems and listening ports cleanly on Terminal surfaces when present.
                if let Some(problems) = problems_item.take() {
                    push_left_sep(&mut left);
                    left.push(problems);
                }
                if !workspace.ports.is_empty() {
                    push_left_sep(&mut left);
                    for port in workspace.ports.iter().take(3) {
                        let number = port.port;
                        left.push(
                            status_button(
                                ("status-port", number as usize),
                                Some("globe"),
                                &format!(
                                    "{} is listening on {number}: open in the browser",
                                    port.process
                                ),
                                None,
                                &p,
                            )
                            .on_click(move |_, _, cx| {
                                cx.open_url(&format!("http://localhost:{number}"))
                            })
                            .child(format!(":{number}"))
                            .into_any_element(),
                        );
                    }
                    if workspace.ports.len() > 3 {
                        let help = workspace.ports[3..]
                            .iter()
                            .map(|p| format!(":{} {}", p.port, p.process))
                            .collect::<Vec<_>>()
                            .join("\n");
                        left.push(
                            status_item("status-more-ports", None, &help, None, &p)
                                .child(format!("+{}", workspace.ports.len() - 3))
                                .into_any_element(),
                        );
                    }
                }
            }
            // Review, History and tools have no shell or cursor, but the
            // folder still follows the tab (Swift's `currentCwd`).
            Some(surface) => {
                if matches!(surface, Surface::AgentActivity(_)) {
                    let counts = self.agent_counts(cx);
                    let waiting = counts.needs_you();
                    let finished = counts.finished;
                    let working = counts.working;
                    let apps = self.total_running_ports();
                    let mut segments: Vec<(String, KitRgba)> = Vec::new();
                    if waiting > 0 {
                        segments.push((format!("{waiting} waiting"), p.attention));
                    }
                    if finished > 0 {
                        segments.push((format!("{finished} finished"), p.success));
                    }
                    if working > 0 {
                        segments.push((format!("{working} working"), p.working));
                    }
                    if apps > 0 {
                        segments.push((crate::tasks::sidebar::apps_running_label(apps), p.success));
                    }
                    if segments.is_empty() {
                        segments.push(("Idle".to_string(), p.text_secondary));
                    }
                    let mut item = status_item(
                        "status-activity-summary",
                        None,
                        "Agent activity summary",
                        None,
                        &p,
                    );
                    for (idx, (text, color)) in segments.into_iter().enumerate() {
                        if idx > 0 {
                            item = item.child(div().text_color(hsla(p.text_tertiary)).child("·"));
                        }
                        item = item.child(div().text_color(hsla(color)).child(text));
                    }
                    right.push(item.into_any_element());
                }
                let folder = surface.directory(cx).or_else(|| {
                    (self.workspace().kind == Kind::Folder).then(|| self.workspace().root.clone())
                });
                if let Some(folder) = folder {
                    let cwd = folder.to_string_lossy().into_owned();
                    let item = status_item("status-cwd", Some("folder"), &cwd, None, &p);
                    left.push(shrinking(item, abbreviate_home(&cwd)).into_any_element());
                }
            }
            None => {}
        }
        right.extend(progress);
        let in_diff_or_changes = self.panel == SidebarPanel::Changes
            || match self.focused_surface() {
                Some(Surface::Review(_)) => true,
                Some(Surface::Editor(e)) => e.read(cx).diff.is_some(),
                _ => false,
            };
        if in_diff_or_changes {
            if let Some((staged, unstaged)) = self
                .changes_staged_unstaged_counts(cx)
                .filter(|&(s, u)| s > 0 || u > 0)
            {
                right.push(
                    status_item(
                        "status-git-stage-summary",
                        None,
                        "Staged and unstaged files",
                        None,
                        &p,
                    )
                    .child(format!("{staged} staged · {unstaged} unstaged"))
                    .into_any_element(),
                );
            }
        }
        if let Some(notice) = self.notice.clone() {
            left.push(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .px(px(6.))
                    .text_color(hsla(p.warning))
                    .child(notice)
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(metrics::STATUS_BAR_HEIGHT))
            .px(px(12.))
            .overflow_hidden()
            .bg(hsla(p.chrome))
            .border_t_1()
            .border_color(hsla(p.hairline))
            .text_size(px(12.))
            .font_features(tabular_figures())
            .text_color(hsla(p.text_secondary))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .overflow_hidden()
                    .children(left),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .children(self.update_item(cx))
                    .children(right),
            )
    }

    /// "Update x.y.z" when a newer Impulse is out, opening its page.
    fn update_item(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = cx
            .try_global::<crate::settings::update_check::AvailableUpdate>()?
            .0
            .clone()?;
        let p = &self.palette;
        let help = format!("Impulse {} is available", update.version);
        let label = format!("Update {}", update.version);
        Some(
            status_button("update", Some("arrow-down"), &help, Some(p.success), p)
                .on_click(move |_, _, cx| cx.open_url(&update.url))
                .child(label)
                .into_any_element(),
        )
    }
}

/// Pure decision logic for `Workbench::tabs_in_sidebar`: tabs live in the
/// sidebar only when the setting is on, the sidebar is visible on the
/// Workspaces drawer, and the active workspace isn't collapsed.
pub(crate) fn tabs_in_sidebar_active(
    sidebar_tabs_setting: bool,
    sidebar_shown: bool,
    panel: SidebarPanel,
    active_workspace_collapsed: bool,
) -> bool {
    sidebar_tabs_setting
        && sidebar_shown
        && panel == SidebarPanel::Workspaces
        && !active_workspace_collapsed
}

/// Format a numeric Activity Rail badge, capping counts above 99 at `"99+"`
/// so the pill never overflows the 40px rail while the exact count stays in
/// the button's tooltip.
pub(crate) fn format_rail_badge(count: usize) -> Option<String> {
    if count == 0 {
        None
    } else if count > 99 {
        Some("99+".to_string())
    } else {
        Some(count.to_string())
    }
}

thread_local! {
    static DRAGGING_TAB_ID: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn dragging_tab_id(cx: &gpui_kit::App) -> Option<u64> {
    if cx.has_active_drag() {
        DRAGGING_TAB_ID.with(std::cell::Cell::get)
    } else {
        DRAGGING_TAB_ID.with(|c| c.set(None));
        None
    }
}

mod widgets;
#[allow(unused_imports)]
use widgets::*;
#[allow(unused_imports)]
pub(crate) use widgets::{
    chrome_button, chrome_icon_button, icon_button, ButtonKind, ChromeCheckbox, DraggedTab,
    SidebarDrag, TabDragPreview, TabSeen,
};

#[cfg(test)]
mod tests;
