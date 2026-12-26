//! The window's frame: on Linux, where Impulse draws it itself (client-side
//! decorations, asked for in `open_main_window`), the titlebar's empty
//! stretch moves the window, zooms it on a double click and opens the
//! window menu on a right click, and minimize, maximize and close sit at
//! its right end, as far as the window manager supports them. On macOS
//! AppKit draws the traffic lights, but the app owns the titlebar's drag
//! (`app_owns_titlebar_drag`), so tabs can be dragged and double-clicked
//! without moving or zooming the window: the empty stretches move it and a
//! double click does what the system setting says. When a Linux window
//! manager decorates the window itself, these stay out of its way.

use std::cell::Cell;

use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::{
    div, point, prelude::*, px, AnyElement, Bounds, CursorStyle, Decorations, MouseButton, Pixels,
    ResizeEdge, Window,
};
use impulse_kit::chrome::ChromePalette;

use crate::workbench::chrome::hsla;

thread_local! {
    /// A press on the drag region that hasn't moved yet.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}

/// Whether Impulse draws the frame (Linux, client-side decorated).
pub(crate) fn is_ours(window: &Window) -> bool {
    cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// The part of the window that shows its content: without the shadow drawn
/// around the frame when that's ours.
pub(crate) fn visible(window: &Window) -> Bounds<Pixels> {
    visible_bounds(
        window.viewport_size(),
        gpui_kit::component::window_paddings(window),
    )
}

fn visible_bounds(size: gpui_kit::Size<Pixels>, shadow: gpui_kit::Edges<Pixels>) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(shadow.left, shadow.top),
        point(
            (size.width - shadow.right).max(shadow.left),
            (size.height - shadow.bottom).max(shadow.top),
        ),
    )
}

/// Whether the titlebar's empty stretches move the window: always on
/// macOS, on Linux with our own frame.
fn drags(window: &Window) -> bool {
    cfg!(target_os = "macos") || is_ours(window)
}

/// Full-bleed background drag layer behind the entire titlebar: any
/// non-control pixel moves the window on drag and zooms on double-click (on
/// macOS per the system setting); on Linux with our own frame, right-click
/// opens the window manager's menu. Interactive controls above it use
/// `.block_mouse_except_scroll()` so clicks/drags never fall through while
/// horizontal wheel scrolling still reaches the tab strip.
pub(crate) fn drag_region(window: &Window) -> gpui_kit::Stateful<gpui_kit::Div> {
    drag_area("titlebar-drag", window).absolute().inset_0()
}

/// An empty part of the titlebar that moves the window, sized by the caller.
pub(crate) fn drag_area(
    id: impl Into<gpui_kit::ElementId>,
    window: &Window,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let region = div().id(id);
    if !drags(window) {
        return region;
    }
    let region = region
        .on_mouse_down(MouseButton::Left, |_, _, _| PRESSED.set(true))
        .on_mouse_up(MouseButton::Left, |_, _, _| PRESSED.set(false))
        .on_mouse_move(|_, window, _| {
            if PRESSED.replace(false) {
                window.start_window_move();
            }
        })
        .on_click(|event, window, _| {
            if event.click_count() >= 2 {
                if cfg!(target_os = "macos") {
                    window.titlebar_double_click();
                } else {
                    window.zoom_window();
                }
            }
        });
    if cfg!(target_os = "macos") {
        return region;
    }
    region.on_mouse_down(MouseButton::Right, |event, window, _| {
        window.show_window_menu(event.position)
    })
}

/// Minimize, maximize (or restore) and close, when the frame is ours.
pub(crate) fn controls(window: &Window, p: &ChromePalette) -> Option<AnyElement> {
    if !is_ours(window) {
        return None;
    }
    let supported = window.window_controls();
    let button = |id: &'static str, label: &'static str, name: IconName, danger: bool| {
        let (hover, pressed, hover_text) = if danger {
            let fg = hsla(p.danger.readable_text());
            (hsla(p.danger), hsla(p.danger.opacity(0.85)), Some(fg))
        } else {
            (hsla(p.hover), hsla(p.pressed), None)
        };
        div()
            .id(id)
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .tooltip(crate::workbench::chrome::tooltip(label))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded_full()
            .text_color(hsla(p.text_secondary))
            .hover(move |s| {
                let s = s.bg(hover);
                match hover_text {
                    Some(fg) => s.text_color(fg),
                    None => s,
                }
            })
            .active(move |s| {
                let s = s.bg(pressed);
                match hover_text {
                    Some(fg) => s.text_color(fg),
                    None => s,
                }
            })
            .block_mouse_except_scroll()
            // Not a drag of the window.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(Icon::new(name).small())
    };
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .ml(px(8.))
            .when(supported.minimize, |d| {
                d.child(
                    button(
                        "window-minimize",
                        "Minimize",
                        IconName::WindowMinimize,
                        false,
                    )
                    .on_click(|_, window, _| window.minimize_window()),
                )
            })
            .when(supported.maximize, |d| {
                let (label, name) = if window.is_maximized() {
                    ("Restore", IconName::WindowRestore)
                } else {
                    ("Maximize", IconName::WindowMaximize)
                };
                d.child(
                    button("window-maximize", label, name, false)
                        .on_click(|_, window, _| window.zoom_window()),
                )
            })
            .child(
                // Closing goes through the same questions as ⌘W on the window.
                button("window-close", "Close", IconName::WindowClose, true).on_click(
                    |_, window, cx| {
                        window.dispatch_action(Box::new(crate::workbench::menus::CloseWindow), cx)
                    },
                ),
            )
            .into_any_element(),
    )
}

/// How far in from the window's edge a press resizes it, and how far along
/// it the corners reach.
const EDGE: f32 = 5.;
const CORNER: f32 = 10.;

/// The window's edges and corners, which resize it when the frame is ours
/// (no window manager border to grab), except edges the window manager has
/// tiled and while it's maximized.
pub(crate) fn resize_edges(window: &Window) -> Option<AnyElement> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return None;
    };
    if !cfg!(target_os = "linux") || window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let handle = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .id(id)
            .absolute()
            .cursor(cursor)
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            })
    };
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    let mut layer = div().absolute().inset_0();
    if top {
        layer = layer.child(
            handle("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                .top_0()
                .left(px(CORNER))
                .right(px(CORNER))
                .h(px(EDGE)),
        );
    }
    if bottom {
        layer = layer.child(
            handle(
                "resize-bottom",
                ResizeEdge::Bottom,
                CursorStyle::ResizeUpDown,
            )
            .bottom_0()
            .left(px(CORNER))
            .right(px(CORNER))
            .h(px(EDGE)),
        );
    }
    if left {
        layer = layer.child(
            handle(
                "resize-left",
                ResizeEdge::Left,
                CursorStyle::ResizeLeftRight,
            )
            .left_0()
            .top(px(CORNER))
            .bottom(px(CORNER))
            .w(px(EDGE)),
        );
    }
    if right {
        layer = layer.child(
            handle(
                "resize-right",
                ResizeEdge::Right,
                CursorStyle::ResizeLeftRight,
            )
            .right_0()
            .top(px(CORNER))
            .bottom(px(CORNER))
            .w(px(EDGE)),
        );
    }
    let corner = |id, edge, cursor| handle(id, edge, cursor).size(px(CORNER));
    if top && left {
        layer = layer.child(
            corner(
                "resize-top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .top_0()
            .left_0(),
        );
    }
    if top && right {
        layer = layer.child(
            corner(
                "resize-top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .top_0()
            .right_0(),
        );
    }
    if bottom && left {
        layer = layer.child(
            corner(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
            )
            .bottom_0()
            .left_0(),
        );
    }
    if bottom && right {
        layer = layer.child(
            corner(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
            )
            .bottom_0()
            .right_0(),
        );
    }
    Some(layer.into_any_element())
}

/// Per-window cache for the X11 SHAPE `SK::INPUT` region on Linux.
///
/// Wayland click-through is handled directly by GPUI Kit's `WindowBorder` via
/// `Window::set_input_region`. GPUI's X11 backend leaves `set_input_region` as
/// a no-op, so we apply the same interactive rectangle (visible frame plus the
/// outer resize hit band) to the X11 window's input shape so clicks in the
/// transparent shadow margin pass through to windows underneath.
#[derive(Default)]
pub(crate) struct InputShapeCache {
    #[cfg(target_os = "linux")]
    last: Option<Option<(i16, i16, u16, u16)>>,
}

impl InputShapeCache {
    #[cfg(target_os = "linux")]
    pub(crate) fn sync(&mut self, window: &Window) {
        use raw_window_handle::{
            HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
        };
        use x11rb::connection::Connection as _;
        use x11rb::protocol::{shape, xproto};

        let (Ok(win), Ok(disp)) = (
            HasWindowHandle::window_handle(window),
            HasDisplayHandle::display_handle(window),
        ) else {
            return;
        };
        let (RawWindowHandle::Xcb(xwin), RawDisplayHandle::Xcb(xdisp)) =
            (win.as_raw(), disp.as_raw())
        else {
            return;
        };
        let Some(conn_ptr) = xdisp.connection else {
            return;
        };

        let desired = gpui_kit::component::window_input_region(window)
            .and_then(|region| x11_input_rect(region, window.scale_factor()));
        if self.last.is_none() && desired.is_none() {
            self.last = Some(None);
            return;
        }
        if self.last == Some(desired) {
            return;
        }

        // SAFETY: `conn_ptr` is the live `xcb_connection_t*` owned by GPUI's
        // X11 backend on the main thread; `should_drop = false` borrows it
        // without closing it when `conn` drops at the end of this function.
        let Ok(conn) = (unsafe {
            x11rb::xcb_ffi::XCBConnection::from_raw_xcb_connection(conn_ptr.as_ptr(), false)
        }) else {
            return;
        };
        let x_window = xwin.window.get();
        let applied = match desired {
            Some((x, y, width, height)) => shape::rectangles(
                &conn,
                shape::SO::SET,
                shape::SK::INPUT,
                xproto::ClipOrdering::YX_BANDED,
                x_window,
                0,
                0,
                &[xproto::Rectangle {
                    x,
                    y,
                    width,
                    height,
                }],
            ),
            None => shape::mask(
                &conn,
                shape::SO::SET,
                shape::SK::INPUT,
                x_window,
                0,
                0,
                x11rb::NONE,
            ),
        };
        if applied.is_ok() {
            let _ = conn.flush();
            self.last = Some(desired);
        } else if matches!(
            applied,
            Err(x11rb::errors::ConnectionError::UnsupportedExtension)
        ) {
            // Don't keep querying an X server that lacks the SHAPE extension.
            self.last = Some(desired);
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn sync(&mut self, _window: &Window) {}
}

#[cfg(any(target_os = "linux", test))]
fn x11_input_rect(region: Bounds<Pixels>, scale: f32) -> Option<(i16, i16, u16, u16)> {
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let left = (f32::from(region.origin.x) * scale).floor();
    let top = (f32::from(region.origin.y) * scale).floor();
    let right = (f32::from(region.origin.x + region.size.width) * scale).ceil();
    let bottom = (f32::from(region.origin.y + region.size.height) * scale).ceil();
    let x = left.clamp(0.0, i16::MAX as f32) as i16;
    let y = top.clamp(0.0, i16::MAX as f32) as i16;
    let w = (right - left).clamp(0.0, u16::MAX as f32) as u16;
    let h = (bottom - top).clamp(0.0, u16::MAX as f32) as u16;
    (w > 0 && h > 0).then_some((x, y, w, h))
}

#[cfg(test)]
mod tests {
    use super::{visible_bounds, x11_input_rect};
    use gpui_kit::{point, px, size, Bounds, Edges};

    #[test]
    fn visible_bounds_subtracts_shadow_and_never_inverts() {
        let shadow = Edges::all(px(12.));

        let normal = visible_bounds(size(px(800.), px(600.)), shadow);
        assert_eq!(normal.origin, point(px(12.), px(12.)));
        assert_eq!(normal.size, size(px(776.), px(576.)));

        // Transient 0x0 viewport during window creation/minimize clamps to 0x0.
        let collapsed = visible_bounds(size(px(0.), px(0.)), shadow);
        assert_eq!(collapsed.origin, point(px(12.), px(12.)));
        assert_eq!(collapsed.size, size(px(0.), px(0.)));

        // Viewport narrower than horizontal shadows clamps width only.
        let narrow = visible_bounds(size(px(10.), px(100.)), shadow);
        assert_eq!(narrow.origin, point(px(12.), px(12.)));
        assert_eq!(narrow.size, size(px(0.), px(76.)));

        // Zero shadow passes through unchanged.
        let unpadded = visible_bounds(size(px(0.), px(0.)), Edges::all(px(0.)));
        assert_eq!(unpadded.origin, point(px(0.), px(0.)));
        assert_eq!(unpadded.size, size(px(0.), px(0.)));
    }

    #[test]
    fn x11_input_rect_scales_and_rounds_outward() {
        let region = Bounds::new(point(px(16.), px(16.)), size(px(1008.), px(808.)));
        assert_eq!(x11_input_rect(region, 1.0), Some((16, 16, 1008, 808)));
        assert_eq!(x11_input_rect(region, 2.0), Some((32, 32, 2016, 1616)));
        assert_eq!(x11_input_rect(region, 1.25), Some((20, 20, 1260, 1010)));

        // Fractional device coordinates round outward so edges stay clickable.
        let frac = Bounds::new(point(px(16.), px(16.)), size(px(1001.), px(801.)));
        assert_eq!(x11_input_rect(frac, 1.25), Some((20, 20, 1252, 1002)));

        // Invalid scale or collapsed rect produces None.
        assert_eq!(x11_input_rect(region, 0.0), None);
        assert_eq!(x11_input_rect(region, f32::NAN), None);
        assert_eq!(
            x11_input_rect(
                Bounds::new(point(px(16.), px(16.)), size(px(0.), px(100.))),
                1.0
            ),
            None
        );
    }
}
